"""Exercise the production codecs using the explicitly built loopback helper."""

import argparse
import json
import os
from pathlib import Path
import runpy
import struct
import subprocess
import threading
from uuid import uuid4


fixture = runpy.run_path(str(Path(__file__).with_name("__main__.py")))
Exchange = fixture["Exchange"]


def send(process, tag, fields):
    payload = bytes([tag]) + json.dumps(fields, separators=(",", ":")).encode()
    process.stdin.write(struct.pack("<I", len(payload)) + payload)
    process.stdin.flush()
    header = process.stdout.read(4)
    if len(header) != 4:
        raise RuntimeError("no frame")
    length, = struct.unpack("<I", header)
    if not 1 <= length <= 256 * 1024:
        raise RuntimeError("invalid response frame size")
    frame = process.stdout.read(length)
    if len(frame) != length:
        raise RuntimeError("incomplete response frame")
    return frame[0], frame[1:]


def request(process, kind, **fields):
    tag, raw = send(process, 0x20, {"kind": kind, **fields})
    if tag != 0xA0:
        raise RuntimeError("unexpected response tag")
    return json.loads(raw)


def check(helper, scratch):
    with Exchange(0, "normal") as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            port_file = scratch / "fixture-port.txt"
            port_file.write_text(str(server.server_port), encoding="ascii")
            system = ("SystemRoot", "SYSTEMROOT", "windir", "TEMP", "TMP") if os.name == "nt" else ()
            child_env = {key: os.environ[key] for key in system if key in os.environ}
            with subprocess.Popen(
                [str(helper)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.PIPE, env=child_env,
            ) as process:
                try:
                    tag, raw = send(process, 0x10, {
                        "data_dir": str(scratch), "tor_bridges": "", "start_timeout_secs": 5,
                    })
                    assert tag == 0x90 and raw == b"\x02"
                    session = request(process, "login", username="synthetic", password="fixture",
                                      totp="123456", remember=False)
                    assert session == {"kind": "session", "active": True}, (
                        session.get("kind"), session.get("code"), server.requests,
                    )
                    balance = request(process, "balances")
                    assert balance == {
                        "kind": "balances",
                        "assets": {"BTC": "0.0005", "GRIN": "12"},
                        "available": {"BTC": "0.0005", "GRIN": "10"},
                    }, balance
                    packet = "BEGINSLATEPACK. synthetic ENDSLATEPACK."
                    answer = request(process, "deposit", amount="2", slatepack=packet)
                    assert answer == {"kind": "deposit_answer", "amount": "2", "slatepack": packet}
                    start = request(process, "withdraw_start", amount="2", totp="123456")
                    assert start.get("kind") == "withdrawal"
                    assert start["fee_limit"] == "0.026"
                    offer = start["offer"]
                    assert offer["amount"] == "2" and offer["receive"] == "1.98"
                    wrong = request(process, "withdraw_finish", finish_key="wrong", slatepack=packet)
                    assert wrong == {"kind": "error", "code": "invalid"}
                    finish = request(process, "withdraw_finish", finish_key=offer["finish_key"], slatepack=packet)
                    assert finish == {
                        "kind": "withdrawal_submitted", "withdrawal_id": 1,
                        "status": "requested", "fee": "0.02", "receive": "1.98",
                    }
                    again = request(process, "withdraw_finish", finish_key=offer["finish_key"], slatepack=packet)
                    assert again == {"kind": "error", "code": "invalid"}
                    assert server.requests.count(("POST", "/grin/withdraw/finish")) == 1
                    server.scenario = "higher-withdrawal-fee"
                    rejected = request(process, "withdraw_start", amount="2", totp="123456")
                    assert rejected == {"kind": "withdrawal_fee_changed", "expected": "0.026",
                                        "offered": "0.027", "cancelled": True}
                    assert server.requests[-5:] == [
                        ("GET", "/status"), ("GET", "/fees"), ("POST", "/grin/withdraw/start"),
                        ("GET", "/withdrawals"), ("POST", "/grin/withdraw/cancel"),
                    ]
                    refused = request(process, "withdraw_finish", finish_key=offer["finish_key"], slatepack=packet)
                    assert refused == {"kind": "error", "code": "invalid"}
                    assert server.requests.count(("POST", "/grin/withdraw/finish")) == 1
                    leave = request(process, "logout")
                    assert leave == {"kind": "acknowledged"}
                    assert not server.session_live
                    requests_after_logout = len(server.requests)
                    assert request(process, "balances") == {"kind": "error", "code": "session_expired"}
                    assert len(server.requests) == requests_after_logout
                    process.stdin.close()
                    assert process.wait(timeout=5) == 0
                    assert not process.stderr.read()
                finally:
                    if process.poll() is None:
                        process.kill()
        finally:
            server.shutdown()
            thread.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--helper", type=Path, required=True)
    parser.add_argument("--scratch-parent", type=Path, required=True)
    args = parser.parse_args()
    parent = args.scratch_parent.resolve(strict=True)
    scratch = parent / f"orko-pipe-{uuid4().hex}"
    scratch.mkdir()
    try:
        check(args.helper.resolve(strict=True), scratch)
    finally:
        (scratch / "fixture-port.txt").unlink(missing_ok=True)
        scratch.rmdir()
    print("OrkoSwap synthetic pipe, login, balances, deposit, withdrawal and logout: PASS")


if __name__ == "__main__":
    main()
