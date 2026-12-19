"""Local GSZKR 0.4.7 acceptance. Read-only Mainnet P2P, no wallet access.
Set GSZKR_047_KIT and GSZKR_047_TOOLS (M3-prover/tools) before running.
Default mode downloads the full header continuation from three independent
public /24s. --offline only verifies an existing length-prefixed header stream.
"""
import argparse
import os
import datetime
import hashlib
import importlib.util
import ipaddress
import json
from pathlib import Path
import re
import struct
import subprocess
import time
from contextlib import closing

MAKER = "GSZKR-Point-Maker-0.4.7"
KIT = Path(os.environ.get("GSZKR_047_KIT", ".")).resolve()
EXE = KIT.parent / MAKER / (MAKER+"-Windows-x64") / "runtime/verify.exe"
POINT = KIT / "points/4149868/GrinSight-Mainnet-4149868.gsz"
TOOLS = Path(os.environ.get("GSZKR_047_TOOLS", ".")).resolve()
PINS = {
    EXE: "d078db2f35b6a03ca3c8dfcf62cc0083c7b7fb04d1cda3e885bf1a80b62769a3",
    POINT: "eeb49ce9391bb0ae22d584a7e01dfcf42a690489ac99d07fb6c823c1c1c603ef",
    TOOLS / "peer.py": "4e2159eb78858aa821acb95e27d70c22c888824c1b3d3ce7e874446e04f92663",
    TOOLS / "extend-point.py": "2a6494945240aeade5448968d4b8fff28d271553d7712b12af7a753b543112ec",
    TOOLS / "make-vectors.py": "b27ba6dd38c10724892594d3a4352f9ef7afa340343503b5d0a8d05d8e7b1da5",
}


def load(name):
    spec = importlib.util.spec_from_file_location(name, TOOLS/(name+".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def require(condition, description):
    if not condition:
        raise ValueError(description)


def utc():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")


def check(raw, target, count, model):
    """Require M4 success on every peer's exact bytes, then compare with GrinSight."""
    start = time.monotonic()
    proc = subprocess.run([EXE, POINT, "--follow", str(count)], input=raw,
                          capture_output=True, timeout=240, check=True)
    line = (proc.stdout + proc.stderr).decode().strip()
    m = re.fullmatch(r"VALID continuation ([0-9]+) ([0-9]+)", line)
    require(m and int(m[1]) == target.height, "unexpected M4 output: "+line[:160])
    pos = 0
    for _ in range(count):
        length, = struct.unpack_from(">H", raw, pos)
        header = raw[pos + 2:pos + 2 + length]
        pos += 2 + length
    require(pos == len(raw), "truncated or trailing data")
    work = model.number(header, 226)
    tip = model.header_id(header).hex()
    prev = header[18:50].hex()
    require(model.number(header, 2) == target.height and work == int(m[2]), "inconsistent header")
    return dict(
        sha256=hashlib.sha256(raw).hexdigest(), bytes=len(raw), headers=count,
        height=target.height, work=work, hash=tip, prev=prev,
        match=tip == target.hash and work == target.work and (not target.prev or prev == target.prev),
        m4=line, verify_ms=round((time.monotonic() - start)*1000),
    )


def sources(peer, lab, run):
    # Only an explicitly selected isolated direct run. Never read a wallet's
    # address book or re-use Tor endpoints in a direct network measurement.
    if run:
        require(re.fullmatch(r"[A-Za-z0-9_-]{1,48}", run), "bad run name")
        directory = lab / ("live-" + run)
        build = directory / "build.json"
        cache = directory / "chain" / "peers-v1-1-direct.json"
        for path in (build, cache):
            require(path.resolve(strict=True) == path and path.stat().st_size <= 1048576, "bad test path")
        info = json.loads(build.read_bytes())
        require(not info["reuse"] and not info["no_control"], "expected an isolated cold control")
        rows = json.loads(cache.read_bytes())["rows"]
        for host, _, _, successes, failures, *_ in rows[:256]:
            ip, _, port = host.rpartition(":")
            if port == "3414" and ":" not in ip and successes > 0 and failures == 0:
                yield "direct", ip
    yield from peer.publication_sources()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--height", required=True, type=int)
    parser.add_argument("--work", required=True, type=int)
    parser.add_argument("--hash", required=True, type=str.lower)
    parser.add_argument("--prev", type=str.lower)
    parser.add_argument("--offline", type=Path, help="verify saved continuation only (zero peers)")
    parser.add_argument("--lab", type=Path, required=True, help="existing directory for the new report")
    parser.add_argument("--direct-run", help="also try successful public Grin peers of this cold lab run")
    args = parser.parse_args()
    output = args.lab.resolve(strict=True)
    run = args.direct_run
    del args.lab, args.direct_run
    require(re.fullmatch("[a-f0-9]{64}",args.hash), "invalid hash")
    require(not args.prev or re.fullmatch("[a-f0-9]{64}",args.prev), "invalid prev")
    for path, pin in PINS.items():
        require(hashlib.sha256(path.read_bytes()).hexdigest() == pin, "different input: "+str(path))
    peer, ep = load("peer"), load("extend-point")
    j, _, peaks, frames = ep.read_point(POINT.read_bytes())
    for header in frames:
        ep.model.append(header, peaks)
    require(ep.model.summary(frames[-62:],peaks) == j[-112:], "point context")
    point = dict(genesis=j[48:80], height=ep.model.number(frames[-1],2),
                 total_work=ep.model.number(frames[-1],226), header_hash=ep.model.header_id(frames[-1]),
                 peaks=list(peaks))
    count = args.height - point["height"]
    require(0 < count <= 100000, "invalid continuation length")
    if args.offline:
        result = check(args.offline.read_bytes(), args, count, ep.model)
        print("OFFLINE, NO PEERS", json.dumps(result), flush=True)
        return 0 if result["match"] else 1

    # Fresh results only. No mixing earlier observations, even for the same height.
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%d-%H%M%S-%f")
    out = output / f"crosscheck-{args.height}-{stamp}"
    out.mkdir()
    print("Writing", out, flush=True)
    rows = []
    report = dict(started=utc(), target=vars(args), from_height=point["height"],
                  verifier=PINS[EXE], point=PINS[POINT], checks=rows, errors=[], matched=0,
                  status="in_progress")

    def save():
        (out/"result.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")

    save()
    seen, nets = set(), set()
    for origin, ip in sources(peer, output, run):
        if len(nets) == 3:
            break
        address = ipaddress.IPv4Address(ip)
        net = str(ipaddress.ip_network(f"{address}/24",strict=False))
        if address in seen or net in nets or not address.is_global or address.is_multicast:
            continue
        seen.add(address)
        started = time.monotonic()
        try:
            raw = bytearray()
            with closing(peer.stream(ip,point,patience=20)) as headers:
                for index, header in enumerate(headers,1):
                    if time.monotonic() - started > 180:
                        raise TimeoutError("per-peer deadline")
                    raw.extend(struct.pack(">H",len(header)))
                    raw.extend(header)
                    if index == count:
                        break
                else:
                    raise ValueError("peer is behind the target")
            received = time.monotonic()
            result = check(bytes(raw),args,count,ep.model)
        except (OSError,ValueError,subprocess.SubprocessError) as exc:
            report["errors"].append(dict(utc=utc(),source=len(seen),error=type(exc).__name__))
            print("UNCONFIRMED", len(seen), type(exc).__name__,flush=True)
            save()
            continue
        if not rows or result["sha256"] != rows[0]["sha256"]:
            (out/(result["sha256"]+".bin")).write_bytes(raw)
        result.update(utc=utc(),origin=origin if origin == "direct" else "seed",source=len(seen),distinct_prefix=len(nets)+1,download_ms=round((received-started)*1000))
        rows.append(result)
        print(json.dumps(result),flush=True)
        if not result["match"] or result["sha256"] != rows[0]["sha256"]:
            report["status"] = "mismatch"
            save()
            return 1
        nets.add(net)
        report["matched"] = len(nets)
        save()
    report["status"] = "pass" if len(nets) == 3 else "incomplete"
    report["finished"] = utc()
    save()
    print(report["status"],"verified distinct /24s:",len(nets),flush=True)
    return 0 if len(nets) == 3 else 2


if __name__ == "__main__":
    raise SystemExit(main())
