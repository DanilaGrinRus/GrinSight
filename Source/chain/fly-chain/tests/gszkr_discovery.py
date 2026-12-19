"""Optional reference discovery check. Loopback only, no wallet or public DHT."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import time

HOST = "127.0.0.1"
ROOM = hashlib.sha256(b"GSZKR/Grin-Mainnet/proof-node/cut-4149868/v2/tcp/19451").digest()[:20]
MAGIC = bytes.fromhex("47535a4b52010103")


def hint(packet, sender, own, age):
    if (sender != HOST or not 0 <= age < 48 or len(packet) != 44
            or packet[:8] != MAGIC or packet[8:24] == own or packet[24:] != ROOM):
        return None
    return sender, 19451


def hello(target):
    with socket.create_connection(target, timeout=5) as stream:
        stream.sendall(b"GSZK\x02\x01\x45")
        with stream.makefile("rb") as reply:
            return reply.read(1024)


def isolated_beacon(child, port):
    # A fixed TCP port may already belong to another program. Only use
    # the port assigned by the OS to this test's own reference process.
    for line in child.stdout:
        event = json.loads(line)
        if event["event"] == "serving":
            ip, tcp = event["listen"].split(":")
            assert ip == HOST and int(tcp) > 0
            raw = hello((HOST, int(tcp)))
            packet = MAGIC + raw[7:23] + ROOM
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as tx:
                tx.bind((HOST, 0))
                tx.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(HOST))
                tx.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 0)
                tx.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
                tx.sendto(packet, ("239.255.194.51", port))
            return int(tcp), packet
    raise RuntimeError("reference server could not start")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--047", dest="v047", action="store_true")
    parser.add_argument("--ephemeral", action="store_true")
    args = parser.parse_args()
    if args.v047:
        kit = Path(os.environ["GSZKR_047_KIT"])
        worker = Path(os.environ["GSZKR_047_WORKER"]).resolve(strict=True)
        expected = "9a8e01172e4ee7bc9253cbfa4d0ed676696daca6e71dda8bfba93f35d43093dd"
        height = 4149904
    else:
        kit = Path(os.environ["GSZKR_046_KIT"])
        worker = Path(os.environ["GSZKR_046_WORKER"]).resolve(strict=True)
        expected = "289443ecc2690e540c60b89b61b98907782935cea75326fb2f9888f8d56d6a2c"
        height = 4149903
    vectors = json.loads((kit / "vectors.json").read_text(encoding="utf-8"))
    digest = hashlib.sha256(worker.read_bytes()).hexdigest()
    if digest != expected:
        raise ValueError("unexpected worker")
    case = next(v for v in vectors["cases"] if v["height"] == height and not v["exit"])
    proof = kit / f"points/{height}/GrinSight-Mainnet-{height}.gsz"
    assert ROOM.hex() == "b02c3bb4e155b73ff2b9be63ceb73e28609ed928"
    ephemeral = args.ephemeral
    own = os.urandom(16)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as rx:
        rx.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        rx.bind(("", 0 if ephemeral else 19452))
        rx.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP,
                      socket.inet_aton("239.255.194.51") + socket.inet_aton(HOST))
        # The pinned worker binds TCP and the multicast sender to localhost
        # in "local" mode. The sender uses TTL 0 even on a multi-homed machine.
        child = subprocess.Popen([str(worker), "--node", "serve", HOST + ":0" if ephemeral else "local", str(proof)],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE if ephemeral else subprocess.DEVNULL)
        try:
            tcp, expected = isolated_beacon(child, rx.getsockname()[1]) if ephemeral else (19451, None)
            end = time.monotonic() + 35
            while child.poll() is None and time.monotonic() < end:
                rx.settimeout(1)
                try:
                    data, (ip, _) = rx.recvfrom(128)
                except socket.timeout:
                    continue
                target = hint(data, ip, own, 0)
                if target is None:
                    continue
                assert not hint(data, ip, data[8:24], 0)
                assert not hint(data, ip, own, 48)
                assert not hint(data, "127.0.1.1", own, 0)
                assert not hint(data + b"x", ip, own, 0)
                assert not hint(data[:-1] + bytes([data[-1] ^ 1]), ip, own, 0)
                assert target == (HOST, 19451)
                if expected is not None:
                    assert expected == data
                raw = hello((HOST, tcp))
                assert raw == (b"GSZK\x02\x01\xc5" + data[8:24] + bytes(8)
                               + bytes.fromhex(case["catalog_v2_hex"]))
                print("PASS", "fixture beacon" if ephemeral else "reference beacon",
                      "loopback multicast, room, source, expiry, reference HELLO and catalog")
                return
            raise TimeoutError("no loopback beacon")
        finally:
            if child.poll() is None:
                child.terminate()
            child.wait(timeout=10)


if __name__ == "__main__":
    main()
