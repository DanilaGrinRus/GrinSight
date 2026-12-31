"""Collects public Grin Mainnet nodes for chain/fly-chain/src/node/spare-nodes.txt.

A wallet takes these addresses only when the nodes behind the names of the
network let it down (node/spare.rs). Nothing is trusted because of the list: a
wallet checks headers, proofs and balance by itself.

    py -3 -I tools-release/collect-nodes.py FILE [EARLIER_FILE]

Asks the named nodes for addresses, then says hello once to each address found.
Kept are nodes that answer with the genesis of Mainnet, are at the tip and serve
the state; one of a /16 network, so that no single owner fills the list. With
EARLIER_FILE only nodes that were there as well are kept: run it twice, some
hours apart, before a release. Uses the standard library only.
"""
import concurrent.futures
import ipaddress
import os
import random
import socket
import struct
import sys
import time

NAMES = ["mainnet-seed.grinnode.live", "grincoin.org", "main.gri.mw", "mainnet.grinffindor.org",
         "main-seed.grin.money", "mainnet.grin-coffee.com", "main.seed.grin.raubritter.org",
         "mainnet.fountainoffairfortune.it"]
GENESIS = bytes.fromhex("40adad0aec27797b48840aa9e00472015c21baea118ce7a2ff1a82c0f8f5bf82")
MAGIC = bytes([97, 61])
HAND, SHAKE, GET_ADDRS, ADDRS = 1, 2, 5, 6
SERVES = 1 | 2 | 16  # headers, state, state by pieces
LIMIT, WAIT, WORKERS, BUDGET = 64, 4, 96, 70
PER_SOURCE = 64  # addresses taken from one node


class Bounded:
    def __init__(self, stream, seconds):
        self.stream, self.until = stream, time.time() + seconds

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False

    def __getattr__(self, name):
        return getattr(self.stream, name)


def address(ip, port):
    return b"\0" + socket.inet_aton(ip) + struct.pack(">H", port)


def read(stream, size):
    """The deadline of a node is kept over all of its bytes, however slow they come."""
    data = b""
    while len(data) < size:
        left = stream.until - time.time()
        if left <= 0:
            raise TimeoutError
        stream.settimeout(min(WAIT, left))
        part = stream.recv(size - len(data))
        if not part:
            raise EOFError
        data += part
    return data


def message(stream):
    head = read(stream, 11)
    size = struct.unpack(">Q", head[3:])[0]
    if head[:2] != MAGIC or size > 1 << 20:
        raise ValueError
    return head[2], read(stream, size)


def hello(peer, ask):
    """(work, capabilities, found addresses) of a node, or None."""
    try:
        with socket.create_connection(peer, WAIT) as plain, Bounded(plain, 2 * WAIT) as stream:
            agent = b"MW/Grin 5.5.2"
            body = (struct.pack(">IIQQ", 1000, 0, random.getrandbits(64), 1) + address("0.0.0.0", 0)
                    + address(*peer) + struct.pack(">Q", len(agent)) + agent + GENESIS)
            stream.sendall(MAGIC + bytes([HAND]) + struct.pack(">Q", len(body)) + body)
            kind, shake = message(stream)
            if kind != SHAKE or shake[-32:] != GENESIS:
                return None
            _, able, work = struct.unpack(">IIQ", shake[:16])
            found = set()
            if ask:
                stream.sendall(MAGIC + bytes([GET_ADDRS]) + struct.pack(">QI", 4, 0))
                while True:
                    kind, body = message(stream)
                    if kind == ADDRS:
                        found = parse(body)
                        break
            return work, able, found
    except (OSError, EOFError, ValueError, IndexError, struct.error):
        return None


def parse(body):
    found, at = set(), 4
    for _ in range(min(struct.unpack(">I", body[:4])[0], 256)):
        if body[at] == 0:
            ip = ipaddress.ip_address(body[at + 1:at + 5])
            port = struct.unpack(">H", body[at + 5:at + 7])[0]
            if ip.is_global and not ip.is_multicast and port >= 1024:
                found.add((str(ip), port))
            at += 7
        else:
            at += 19
    return found


def resolve(name):
    try:
        return {(info[4][0], 3414) for info in socket.getaddrinfo(name, 3414, socket.AF_INET, socket.SOCK_STREAM)}
    except OSError:
        return set()


def main():
    began = time.time()
    pool = concurrent.futures.ThreadPoolExecutor(WORKERS)
    named = set().union(*pool.map(resolve, NAMES))
    known, answers = set(named), {}
    asked = {pool.submit(hello, peer, True): peer for peer in named}
    while asked and time.time() - began < BUDGET:
        done, _ = concurrent.futures.wait(asked, timeout=1, return_when=concurrent.futures.FIRST_COMPLETED)
        for job in done:
            peer, answer = asked.pop(job), job.result()
            if not answer:
                continue
            answers[peer] = answer
            fresh = set(random.sample(sorted(answer[2] - known), min(PER_SOURCE, len(answer[2] - known))))
            known |= fresh
            asked.update({pool.submit(hello, other, True): other for other in fresh})
    pool.shutdown(wait=False, cancel_futures=True)
    # What the tip is, only the nodes behind the names say: anybody can put up
    # many others that agree with each other.
    works = sorted(answers[peer][0] for peer in named if peer in answers)
    if len(works) < 5:
        sys.exit("too few named nodes answered")
    middle = works[len(works) // 2]
    earlier = None
    if len(sys.argv) > 2:
        with open(sys.argv[2], encoding="ascii") as file:
            earlier = {line.strip() for line in file if line.strip() and not line.startswith("#")}
    good, networks = [], {str(ipaddress.ip_network(ip + "/16", strict=False)) for ip, _ in named}
    candidates = [peer for peer, (work, able, _) in answers.items()
                  if peer not in named and able & SERVES == SERVES and abs(work - middle) < middle // 100_000]
    random.SystemRandom().shuffle(candidates)
    for peer in candidates:
        network = str(ipaddress.ip_network(peer[0] + "/16", strict=False))
        text = "%s:%d" % peer
        if network not in networks and (earlier is None or text in earlier):
            networks.add(network)
            good.append(text)
    good = sorted(good[:LIMIT])
    with open(sys.argv[1], "w", encoding="ascii", newline="\n") as file:
        file.write("# Public Mainnet nodes, tools-release/collect-nodes.py, %s\n" % time.strftime("%Y-%m-%d", time.gmtime()))
        file.writelines(line + "\n" for line in good)
    print("named %d, known %d, answered %d, serve the state %d, kept %d, %.0f s"
          % (len(named), len(known), len(answers), len(candidates), len(good), time.time() - began))


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    main()
    sys.stdout.flush()
    os._exit(0)  # a node that never ends must not keep the program
