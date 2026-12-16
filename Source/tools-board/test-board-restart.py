"""Run the real wallet host and loopback-test fly-board with two new Testnet profiles."""
import argparse
import base64
from collections import Counter
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

from websockets.exceptions import ConnectionClosed
from websockets.sync.server import serve

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools-audit"))
from check_import_and_sync import Host, Refused, require

LISTING, REPLY = 30402, 1059
PHOTO_HOST = "photos.example.org"
PHOTO_LIMIT = 112 * 1024


def until(label, check, seconds=120):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(.25)
    raise RuntimeError(label)


def sample_jpeg():
    """One grey 8x8 MCU. Two empty comment payloads exercise the full RPC byte limit."""
    def segment(marker, payload):
        return bytes([255, marker]) + (len(payload) + 2).to_bytes(2, "big") + payload

    image = (segment(0xdb, bytes([0]) + bytes([1]) * 64)
             + segment(0xc0, bytes.fromhex("08 0008 0008 01 01 11 00"))
             + segment(0xc4, bytes.fromhex("0001") + bytes(16) + bytes.fromhex("1001") + bytes(16))
             + segment(0xda, bytes.fromhex("01 01 00 00 3f 00"))
             + bytes.fromhex("3f ffd9"))
    header = bytes.fromhex("ffd8") + segment(0xfe, bytes(PHOTO_LIMIT // 2))
    return header + segment(0xfe, bytes(PHOTO_LIMIT - len(header) - len(image) - 4)) + image


def check_refused(wallet, method, expected, **params):
    try:
        wallet.call("host.board." + method, params)
    except Refused as error:
        require(error.kind == expected, f"{method} refused with {error.kind}, expected {expected}")
        return
    raise ValueError(f"{method} not refused")


def photo_call(wallet, method, expected="ready", **params):
    ticket = wallet.call("host.board." + method, dict(params, direct_confirmed=True))["ticket"]

    def finished():
        result = wallet.call("host.board.photo_result", {"ticket": ticket})
        return result if result["state"] != "pending" else None

    result = until(method, finished)
    require(result["state"] == expected, f"{method} returned {result['state']}, expected {expected}")
    require(finished() == {"state": "failed"}, "photo result remained readable")
    return result


def matches(query, event):
    if event["kind"] not in query.get("kinds", [event["kind"]]):
        return False
    if not query.get("since", 0) <= event["created_at"] <= query.get("until", 2**63):
        return False
    return all(any(len(tag) >= 2 and tag[0] == key[1:] and tag[1] in values
                   for tag in event["tags"]) for key, values in query.items() if key.startswith("#"))


class Relay:
    def __init__(self):
        self.lock = threading.Lock()
        self.events = {}
        self.received = Counter()
        self.sent_ok = Counter()
        self.served = Counter()
        self.withhold = {LISTING, REPLY}
        self.server = serve(self.handle, "127.0.0.1", 0, open_timeout=5, close_timeout=2)
        self.port = self.server.socket.getsockname()[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.thread.join(5)

    def handle(self, ws):
        try:
            for raw in ws:
                message = json.loads(raw)
                if message[0] == "REQ":
                    sub = message[1]
                    with self.lock:
                        rows = [ev for ev in self.events.values()
                                if any(matches(q, ev) for q in message[2:])]
                    for ev in rows:
                        ws.send(json.dumps(["EVENT", sub, ev]))
                        with self.lock:
                            self.served[ev["id"]] += 1
                    ws.send(json.dumps(["EOSE", sub]))
                elif message[0] == "EVENT":
                    ev = message[1]
                    event_id = ev["id"]
                    with self.lock:
                        self.events[event_id] = ev
                        self.received[event_id] += 1
                        drop = ev["kind"] in self.withhold
                    if drop:
                        ws.socket.shutdown(socket.SHUT_RDWR)
                        return
                    ws.send(json.dumps(["OK", event_id, True, ""]))
                    with self.lock:
                        self.sent_ok[event_id] += 1
        except (OSError, ConnectionClosed):
            pass

    def ids(self, kind):
        with self.lock:
            return {key for key, ev in self.events.items() if ev["kind"] == kind}

    def allow(self, kind):
        with self.lock:
            self.withhold.remove(kind)


def child_pid(host):
    if os.name == "nt":
        expression = f"(Get-CimInstance Win32_Process -Filter \"ParentProcessId={host.proc.pid} AND Name='fly-board.exe'\").ProcessId"
        text = subprocess.check_output(["powershell", "-NoProfile", "-NonInteractive", "-Command",
                                        expression], text=True, timeout=20)
        return int(text.strip())
    children = Path(f"/proc/{host.proc.pid}/task/{host.proc.pid}/children")
    # The worker creating the child can be a different thread in the same process.
    tasks = children.parent.parent
    candidates = {pid for path in tasks.glob("*/children") for pid in path.read_text().split()
                  if Path(f"/proc/{pid}/comm").read_text().strip() == "fly-board"}
    pid, = candidates
    return int(pid)


def run(host_path, board_path):
    probe = subprocess.run([board_path, "--check-test-route"], capture_output=True, text=True, timeout=10)
    require(probe.returncode == 0 and probe.stdout.strip() == "board-test-loopback-only",
            "use fly-board built with --features loopback-test")
    with ExitStack() as stack:
        relay = Relay()
        stack.callback(relay.close)
        temp = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="board-restart-")))
        exe = temp / host_path.name
        shutil.copy2(host_path, exe)
        staged_board = temp / ("fly-board" + board_path.suffix)
        shutil.copy2(board_path, staged_board)
        (temp / "board-test-port").write_text(str(relay.port), encoding="ascii")
        photo_dir = temp / "board-test-photos"
        photo_dir.mkdir()
        passwords = {name: secrets.token_urlsafe() for name in ("author", "reader")}
        hosts = {}
        children = {}

        def start(name, fresh):
            root = temp / name
            root.mkdir(exist_ok=True)
            env = {**os.environ, "LOCALAPPDATA": str(root / "local"), "APPDATA": str(root / "roaming")}
            wallet = stack.enter_context(Host(exe, None, root, env))
            hosts[name] = wallet
            if fresh:
                wallet.call("host.profile.create", {"network": "test", "password": passwords[name]})
            wallet.call("host.unlock", {"password": passwords[name]})
            if fresh:
                wallet.call("host.connection", {"action": "direct", "consent": True})
                wallet.call("host.board.configure", {"enabled": True, "confirmed": True, "direct_allowed": True})
                wallet.call("host.board.configure", {"photo_host": PHOTO_HOST, "auto_photos": False})
                wallet.call("paycore.identity.create")
            last = None
            def ready():
                nonlocal last
                status = wallet.call("host.board.status")
                observation = (status["phase"], status["reason"], status["route"])
                if observation != last:
                    print(f"{name}: phase={observation[0]} reason={observation[1]} route={observation[2]}", flush=True)
                    last = observation
                return status["phase"] == "ready"
            until("board startup in " + name, ready)
            status = wallet.call("host.board.status")
            require(status["photo_host"] == PHOTO_HOST and not status["auto_photos"], "lost photo settings")
            pid = child_pid(wallet)
            require(pid != children.get(name), "board process did not restart")
            children[name] = pid
            print(f"{name} host={wallet.proc.pid}, fly-board={pid}, fresh={fresh}", flush=True)
            return wallet

        def restart(name):
            wallet = hosts[name]
            before = wallet.proc.pid
            wallet.proc.kill()
            wallet.proc.wait(timeout=10)
            result = start(name, False)
            require(result.proc.pid != before, "host did not restart")
            return result

        def state(wallet):
            return (wallet.call("host.board.status").get("activity") or {}).get("state")

        def messages(wallet):
            return [m for th in wallet.call("host.board.thread", {"id": identity})["threads"]
                    for m in th["messages"]]

        author = start("author", True)
        reader = start("reader", True)
        draft = dict(title="Clock", text="Table clock", category="sell", locale="en", tags=[],
                     direct_confirmed=True, publication_token=secrets.token_hex(16))
        check_refused(author, "check_listing", "board_private_reference",
                      **dict(draft, text="Message me at npub1-example"))
        # The same UTF-8 body fits alone, but five image tags take the signed
        # event over 8 KiB. This must fail before even the first upload.
        long_draft = dict(draft, text="📷" * 1800)
        author.call("host.board.check_listing", long_draft)
        check_refused(author, "check_listing", "invalid_params", **dict(long_draft, photo_count=5))
        check = author.call("host.board.check_listing", dict(draft, photo_count=5))
        require(check["photo_host"] == PHOTO_HOST, "preflight returned another photo host")
        require(not relay.ids(LISTING), "preflight created a listing")
        require(not author.call("host.board.feed", {"view": "mine"})["my_listings"], "preflight saved a draft")
        jpeg = sample_jpeg()
        encoded = base64.b64encode(jpeg).decode("ascii")
        check_refused(author, "photo_upload", "board_direct_consent", host=PHOTO_HOST, data=encoded)
        photo = photo_call(author, "photo_upload", host=PHOTO_HOST, data=encoded)["photo"]
        require(photo == {"host": PHOTO_HOST, "sha256": hashlib.sha256(jpeg).hexdigest()}, "wrong upload hash")
        check_refused(reader, "photo_download", "board_photo", photo=photo, direct_confirmed=True)
        draft["photos"] = [photo]
        identity = author.call("host.board.publish", draft)["id"]
        until("lost listing receipt", lambda: state(author) == "unknown")
        listing_id, = relay.ids(LISTING)
        require(relay.sent_ok[listing_id] == 0, "positive listing receipt before restart")
        author = restart("author")
        own, = author.call("host.board.feed", {"view": "mine"})["my_listings"]
        require(own["photos"] == [photo], "photo absent from own listing after restart")
        relay.allow(LISTING)
        require(author.call("host.board.publish", draft)["id"] == identity, "new listing on retry")
        until("listing acknowledgement", lambda: state(author) == "accepted")
        listing = until("public listing", lambda: next((item for item in
                        reader.call("host.board.feed", {"view": "public"})["listings"]
                        if item["id"] == identity), None))
        require(relay.ids(LISTING) == {listing_id} and relay.received[listing_id] >= 2
                and relay.sent_ok[listing_id] >= 1, "listing not replayed exactly once logically")
        print("PASS listing after lost receipt and process restart: one signed event", flush=True)
        url = f"https://{PHOTO_HOST}/{photo['sha256']}.jpg"
        with relay.lock:
            event = relay.events[listing_id]
            require(["image", url] in event["tags"] and encoded not in json.dumps(event), "wrong image tag")
        require(listing["photos"] == [photo], "photo absent from public listing")
        check_refused(reader, "photo_download", "board_direct_consent", photo=photo)
        check_refused(reader, "photo_download", "board_photo", photo=photo, automatic=True, direct_confirmed=True)
        downloaded = photo_call(reader, "photo_download", photo=photo)
        require(base64.b64decode(downloaded["data"], validate=True) == jpeg, "reader received other bytes")
        print(f"PASS loopback photo: {len(jpeg)} bytes, signed reference, one-use result, Direct consent", flush=True)

        reply = {"id": identity, "text": "Is this clock available?", "direct_confirmed": True}
        reader.call("host.board.reply", reply)
        until("lost reply receipt", lambda: state(reader) == "unknown")
        outer_id, = relay.ids(REPLY)
        require(relay.sent_ok[outer_id] == 0, "positive reply receipt before restart")
        pending, = messages(reader)
        require(not pending["incoming"] and pending["delivery"] == "unknown", "missing pending reply")
        until("first incoming notification", lambda: author.call("host.board.status")["unseen"] == 1)
        incoming, = messages(author)
        require(incoming["incoming"] and incoming["text"] == reply["text"] and incoming["unseen"],
                "missing decrypted reply before receipt")
        reader = restart("reader")
        require(messages(reader) == [pending], "pending envelope was lost at restart")
        saved, = reader.call("host.board.feed", {"view": "favorites"})["favorites"]
        require(saved["photos"] == [photo], "photo absent from favorite after restart")
        require(photo_call(reader, "photo_download", photo=photo)["data"] == encoded, "favorite image changed")
        with relay.lock:
            served_before = relay.served[outer_id]
        author = restart("author")
        until("recipient re-read of same signed event", lambda: relay.served[outer_id] > served_before)
        relay.allow(REPLY)
        reader.call("host.board.reply", reply)
        until("reply confirmation", lambda: state(reader) == "accepted")
        sent, = messages(reader)
        require(sent["id"] == pending["id"] and sent["delivery"] == "accepted", "new outgoing row")
        require(relay.ids(REPLY) == {outer_id} and relay.received[outer_id] >= 2
                and relay.sent_ok[outer_id] >= 1, "new envelope on retry")
        require(messages(author) == [incoming] and author.call("host.board.status")["unseen"] == 1,
                "duplicate incoming reply or notification")
        thread = author.call("host.board.thread", {"id": identity})["selected"]
        author.call("host.board.seen", {"id": identity, "thread": thread, "messages": [incoming["id"]]})
        require(author.call("host.board.status")["unseen"] == 0, "notification not consumed")
        with relay.lock:
            served_before = relay.served[outer_id]
        author = restart("author")
        # The host handles one board job at a time. Seeing the next inbox poll proves
        # the previous replay completed before we inspect the persistent unread count.
        until("two recipient re-reads after consuming the notification",
              lambda: relay.served[outer_id] >= served_before + 2)
        row, = messages(author)
        require(row["id"] == incoming["id"] and not row["unseen"] and
                author.call("host.board.status")["unseen"] == 0, "consumed notification returned")
        print(f"PASS reply: {relay.received[outer_id]} writes, one signed envelope, one outgoing, "
              "one incoming, unseen 1 -> 0 after reading, still 0 after process restart", flush=True)
        # The host must distinguish a newly saved contact from a second
        # introduction. Only the first receipt schedules a comparison.
        key = reader.call("paycore.identity.get")["public"]
        require(not author.call("paycore.contacts.list")["contacts"], "unexpected existing contact")
        seen_cards = set()
        for label, expected in [("First alias", True), ("Second alias", False)]:
            reader.call("host.board.contact_card", {"id": identity, "name": label, "direct_confirmed": True})

            def next_card():
                return next((m for m in messages(author) if m["incoming"] and
                             m["kind"] == "contact_card" and m["id"] not in seen_cards), None)

            card = until("private contact card", next_card)
            seen_cards.add(card["id"])
            result = author.call("host.board.accept_card",
                                 {"id": identity, "thread": thread, "message_id": card["id"]})
            require(result.get("added") is expected and result.get("key") == key,
                    "wrong new-contact receipt")
            contact, = author.call("paycore.contacts.list")["contacts"]
            require(contact["name"] == "First alias" and contact["address"], "lost or changed card")
            until("private card acknowledged", lambda: state(reader) == "accepted")
            if expected:
                author = restart("author")
        print("PASS private cards: new once, repeat after restart preserves original details", flush=True)
        blob = photo_dir / hashlib.sha256(url.encode("ascii")).hexdigest()
        require(blob.read_bytes() == jpeg, "missing loopback image")
        # Change a dummy comment byte without changing the JPEG framing.
        blob.write_bytes(jpeg[:10] + bytes([1]) + jpeg[11:])
        failed = photo_call(reader, "photo_download", expected="failed", photo=photo)
        require("data" not in failed, "corrupt bytes leaked into a failed result")
        print("PASS saved photo after reader restart and rejection of corrupted response", flush=True)
        for label, path in [("host", exe), ("fly-board", staged_board)]:
            print(f"{label} SHA-256 {hashlib.sha256(path.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--board", type=Path, required=True)
    options = parser.parse_args()
    run(options.host.resolve(strict=True), options.board.resolve(strict=True))
