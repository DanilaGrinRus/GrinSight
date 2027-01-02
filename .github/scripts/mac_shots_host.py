#!/usr/bin/env python3
"""Stands before the real wallet program while the Mac window has its picture
taken: every question goes to the wallet, and a few answers are replaced by made
up payments and people. Nothing of it is packed or released."""
import json, os, subprocess, sys, threading, time

real = os.path.join(os.path.dirname(os.path.abspath(__file__)), "grinsight-host-real")
child = subprocess.Popen([real, *sys.argv[1:]], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
asked, lock = {}, threading.Lock()
TIP = 1_500_000
KEY = {name: f"{i:02x}" * 32 for i, name in enumerate(["Anna", "Boris", "Coffee shop", "Vera"], 0x11)}


def contact(name, checked, level):
    return {"key": KEY[name], "linked_key": None, "npub": None, "transport": "nostr", "name": name, "address": f"{level + 3:02x}" * 32,
            "checked": checked, "level": level, "automatic": checked, "channel_active": True}


def send(op, state, amount, height=None, to=None, **more):
    return {"op": op, "state": state, "amount": str(amount), "fee": "23000000", "slate_id": op * 8, "signed": height is not None or state == "finalized",
            "kernel_height": height, "kernel_excess": ("08" + op * 32)[:66] if height else None, "made_height": (height or TIP) - 2, "deliver_to": to, **more}


SAMPLE = {
    "paycore.wallet.chain_status": {"state": "at_tip", "tip_height": TIP, "selected_height": TIP, "confirmed_time": int(time.time()), "signing_wait": None, "k_conf": 10,
        "balance": {"spendable": "24137000000", "reserved": "2023000000", "immature": "0", "kept": "0", "incomplete": False}},
    "paycore.history": {"at_tip": True, "tip_height": TIP, "k_conf": 10, "next_cursor": None, "past": [], "received_from": [], "found": [],
        "sends": [send("a1", "prepared", 1_500_000_000, to=KEY["Anna"], reserved="2023000000", reply_held=True, reply_needs_signature=True),
                  send("b2", "confirmed", 3_000_000_000, TIP - 90, KEY["Coffee shop"], settled=True), send("c3", "finalized", 250_000_000, to=KEY["Vera"], broadcast_accepted=True),
                  send("d4", "confirmed", 120_000_000, TIP - 2900, settled=True)],
        "incoming": [{"amount": "12000000000", "status": "confirmed", "slate_id": "e5" * 8, "kernel_height": TIP - 30, "settled": True, "reply_kept": True, "kernel_excess": "09" + "e5" * 32},
                     {"amount": "5000000000", "status": "preliminary", "slate_id": "f6" * 8, "kernel_height": TIP - 2, "reply_kept": True}]},
    "paycore.contacts.list": {"contacts": [contact("Anna", True, 2), contact("Boris", False, 0), contact("Coffee shop", True, 2), contact("Vera", False, 1)]},
    "paycore.messages.summary": {"conversations": [{"key": KEY["Anna"], "count": 4, "received_in_session": 2}, {"key": KEY["Boris"], "count": 1, "received_in_session": 0}]},
}


def nodes():
    rows = [{"address": f"#{i}", "height": TIP if i < 7 else TIP - 1, "delay": 60 + 17 * i, "down": 40_000 * i, "up": 9_000, "age": 600 * i, "role": "sync", "state": "active"} for i in range(1, 9)]
    now = int(time.time())
    return {"tor": False, "rows": rows, "requested": 0, "pending": 0, "done": 0, "onions": 0, "onion_live": 0, "onion_rejected": 0,
            "countries": {"nodes": {"DE": 3, "US": 2, "FI": 1, "JP": 1}, "onion": 1, "local": 0, "unknown": 0, "dated": "2026-12-02"},
            "watch": {"switches": {"total": 1, "deepest": 1, "since": now - 7200, "last": [{"number": 1, "seen": now - 2600, "shared": TIP - 44, "removed": 1, "added": 2}]},
                      "pace": {"spans": [(37 * i * i + 11) % 170 + 5 for i in range(60)], "from": TIP - 60, "to": TIP, "time": now - 40, "difficulty": 2_310_455}}}


def messages(key):
    now = int(time.time())
    talk = {KEY["Anna"]: [("in", 9000, "Hi! Did the coins arrive?"), ("out", 8800, "Yes, thank you. I am sending the rest now."), ("in", 400, "Great. Dinner on Friday?"), ("in", 300, "I can pay for the tickets in GRIN.")],
            KEY["Boris"]: [("in", 90_000, "Hello, we met on the board.")]}.get(key, [])
    return {"messages": [{"id": str(i), "dir": way, "at": now - ago, "text": text, "state": "received" if way == "in" else "relay_accepted"} for i, (way, ago, text) in enumerate(talk)]}


money = {"locked": False}


def answers():
    for line in child.stdout:
        try:
            said = json.loads(line)
            with lock:
                method, params = asked.pop(json.dumps(said.get("id")), (None, None)) if "id" in said else (None, None)
            new = messages(params.get("key")) if method == "paycore.messages.list" else SAMPLE.get(method)
            if method == "paycore.chain.checkpoint_control" and ((params or {}).get("request") or {}).get("action") == "peers":
                new = nodes()
            # the released process under this one does not know these calls yet (ADR-098)
            if method in ("host.money.lock", "host.money.unlock"):
                money["locked"] = method.endswith(".lock")
                new = dict(money)
            if method == "host.status" and isinstance(said.get("result"), dict):
                new = {**said["result"], "words_due": False, "money_locked": money["locked"]}
            if new is not None:
                said.pop("error", None)
                line = (json.dumps({**said, "result": new}) + "\n").encode()
        except ValueError:
            pass
        sys.stdout.buffer.write(line)
        sys.stdout.buffer.flush()


reader = threading.Thread(target=answers, daemon=True)
reader.start()
for line in sys.stdin.buffer:
    try:
        question = json.loads(line)
        with lock:
            asked[json.dumps(question.get("id"))] = (question.get("method"), question.get("params") or {})
    except ValueError:
        pass
    child.stdin.write(line)
    child.stdin.flush()
child.stdin.close()
child.wait()
reader.join(5)
