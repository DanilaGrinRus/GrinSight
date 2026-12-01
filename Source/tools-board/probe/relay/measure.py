"""Run bounded board measurements. Only the Rust subprocess has network code."""
import argparse
import concurrent.futures as cf
import contextlib
import datetime as dt
import json
import os
from pathlib import Path
import subprocess
import threading
import time

RELAYS = ("relay.floonet.dev", "relay.damus.io", "nos.lol", "relay.primal.net",
          "relay.nostr.band", "relay.snort.social", "nostr.mom")
WINDOWS = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def load(path):
    return json.loads(path.read_text(encoding="utf-8"))


def store(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(".writing")
    tmp.write_text(json.dumps(data, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    os.replace(tmp, path)


def record(path, fn):
    if path.exists():
        return load(path)
    value = fn()
    store(path, value)
    return value


class Arti:
    def __init__(self, exe, folder):
        folder.mkdir(parents=True, exist_ok=True)
        self.lock = threading.Lock()
        self.next_id = 0
        self.pending = {}
        self.ready = cf.Future()
        self.started = time.monotonic()
        self.child = subprocess.Popen([exe, "serve", folder], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, text=True, encoding="utf-8",
                                      creationflags=WINDOWS)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        try:
            for line in self.child.stdout:
                msg = json.loads(line)
                if "ready_ms" in msg:
                    self.ready.set_result(msg["ready_ms"])
                else:
                    with self.lock:
                        result = self.pending.pop(msg["id"])
                    data = msg["result"]
                    data["process_to_response_ms"] = int((time.monotonic()-self.started)*1000)
                    result.set_result(data)
        finally:
            error = RuntimeError("Arti probe exited")
            if not self.ready.done():
                self.ready.set_exception(error)
            with self.lock:
                for pending in self.pending.values():
                    if not pending.done():
                        pending.set_exception(error)
                self.pending.clear()

    def call(self, relay, op, data):
        start = time.time()
        try:
            self.ready.result(timeout=165)
            with self.lock:
                self.next_id += 1
                idx = self.next_id
                result = self.pending[idx] = cf.Future()
                self.child.stdin.write(json.dumps(dict(id=idx, relay=relay, op=op, data=data))+"\n")
                self.child.stdin.flush()
            result_data = result.result(timeout=240)
        except (RuntimeError, OSError, TimeoutError) as exc:
            result_data = {"error": str(exc) or "worker timeout"}
        return dict(relay=relay, request=data, start=start, finish=time.time(), result=result_data)

    def close(self):
        self.child.stdin.close()
        try:
            self.child.wait(timeout=100)
        except subprocess.TimeoutExpired:
            self.child.terminate()
            self.child.wait(timeout=10)
        self.reader.join(timeout=2)


def req(session, host, name, flt, op="req"):
    return session.call(host, op, ["COUNT" if op=="count" else "REQ", name, flt])


def publish(session, host, event):
    raw = session.call(host, "event", ["EVENT", event])
    oks = [f for f in raw["result"].get("frames", []) if isinstance(f,list)
           and len(f)>=3 and f[:2]==["OK",event["id"]] and type(f[2]) is bool]
    raw["ack"] = oks[0][2] if oks else None
    return raw


def bundle(args, host):
    path = args.evidence / host / "public_bundle.json"
    def prepare():
        data = json.loads(subprocess.check_output([args.exe, "prepare"], timeout=120, creationflags=WINDOWS))
        if len({e["pubkey"] for e in data["listings"]}) != 2:
            raise ValueError("each listing must use a fresh key")
        return data
    return record(path, prepare)


def observed(session, host, name, flt, ids):
    row = req(session, host, name, flt)
    res = row["result"]
    verified = set(res.get("verified_ids", []))
    row["observed"] = {i: ("present" if i in verified else
        "absent_at_eose" if res.get("end")=="EOSE" else "inconclusive") for i in ids}
    return row


def filters(b):
    first, second = b["listings"]
    ids = [first["id"],second["id"]]
    return {"tag": ({"kinds":[30402],"authors":[first["pubkey"],second["pubkey"]],
                     "#t":["grinsight-test"],"limit":4}, ids),
            "board": ({"kinds":[30402],"#a":[b["board_ref"]],"limit":4}, ids[1:]),
            "id": ({"ids":ids,"limit":4}, ids)}


def parallel(items, function):
    with cf.ThreadPoolExecutor(max_workers=len(items)) as pool:
        tasks = [pool.submit(function, item) for item in items]
        return [t.result() for t in tasks]


def run_phase(args, label, function):
    with contextlib.closing(Arti(args.exe, args.state/"retention")) as session:
        def one(host):
            folder = args.evidence / host
            function(session, host, folder, load(folder/"public_bundle.json"))
        parallel(RELAYS, one)
    print(label, dt.datetime.now(dt.timezone.utc).isoformat(), flush=True)


def initial(s, host, folder, b):
    def send(item):
        name, ev = item
        record(folder/f"publish_{name}.json", lambda: publish(s, host, ev))
    parallel((("listing",b["listings"][0]),("linked",b["listings"][1])),send)
    # Begin the one-minute timer independently of gift and descriptor delivery.
    with cf.ThreadPoolExecutor(max_workers=3) as pool:
        minute = pool.submit(stage_mark(None,60),s,host,folder,b)
        descriptor = pool.submit(send,("descriptor",b["descriptor"]))
        send(("gift",b["gift"]))
        record(folder/"gift_inbox.json", lambda: observed(s, host, "gift",
               {"kinds":[1059],"#p":[b["owner"]],"limit":6}, [b["gift"]["id"]]))
        descriptor.result()
        minute.result()


def wait_until(due):
    while (left := due - time.time()) > 0:
        time.sleep(min(left, 60))


def stage_mark(args, stage):
    def action(s, host, folder, b):
        receipts = [load(folder/f"publish_{x}.json")["finish"] for x in ("listing","linked")]
        anchor = max(receipts)
        wait_until(anchor + stage)
        for name, (flt, ids) in filters(b).items():
            def read():
                raw = observed(s, host, name, flt, ids)
                raw["scheduled_after_s"] = stage
                raw["actual_after_s"] = raw["start"] - anchor
                return raw
            record(folder/f"read_{stage}_{name}.json", read)
        if stage == 86400:
            for name, event in zip(("listing","linked","descriptor"),
                                   [*b["delete_listings"], b["delete_descriptor"]]):
                wait_until(event["created_at"])
                record(folder/f"delete_{name}.json", lambda: publish(s, host, event))
            for name, (flt, ids) in filters(b).items():
                record(folder/f"after_delete_{name}.json", lambda: observed(s,host,name,flt,ids))
    return action


def monitor(args):
    parallel(RELAYS, lambda host: bundle(args,host))
    run_phase(args,"publications",initial)
    remaining(args,(3600,86400))


def resume(args):
    # A recovery process must never start a fresh publication or replace the
    # sample with a new synthetic key. Run only against a completed dispatch.
    for host in RELAYS:
        folder=args.evidence/host
        load(folder/"public_bundle.json")
        for item in ("listing","linked","descriptor","gift"):
            load(folder/f"publish_{item}.json")
    remaining(args,(60,3600,86400))


def remaining(args, stages):
    for seconds in stages:
        required=[f"read_{seconds}_{key}.json" for key in ("tag","board","id")]
        if seconds==86400:
            required.extend([f"delete_{k}.json" for k in ("listing","linked","descriptor")])
            required.extend([f"after_delete_{k}.json" for k in ("tag","board","id")])
        if all((args.evidence/h/k).exists() for h in RELAYS for k in required):
            continue
        # Relaunch Arti for each measurement, without holding circuits while sleeping.
        due = min(max(load(args.evidence/h/f"publish_{p}.json")["finish"] for p in ("listing","linked"))
                  for h in RELAYS) + seconds
        wait_until(due - 15)
        run_phase(args,f"read +{seconds}s",stage_mark(args,seconds))


def survey(args):
    def measure(host):
        folder = args.evidence/host
        row = record(folder/"nip11.json", lambda: s.call(host,"nip11",None))
        doc = row["result"].get("document")
        doc = doc if isinstance(doc,dict) else {}
        lim = (doc.get("limitation") or {}).get("max_limit")
        declared = type(lim) is int and lim>0
        limit = lim if declared else 500
        for days in (7,14,30):
            since = int(time.time()) - days*86400
            def wide():
                res = req(s,host,"listings",{"kinds":[30402],"since":since,"limit":limit})
                res["limit_origin"] = "declared" if declared else "fallback"
                return res
            w = record(folder/f"wide_{days}.json",wide)
            if 45 in doc.get("supported_nips",[]) or not doc:
                filt = {"kinds":[30402],"since":w["request"][2]["since"]}
                record(folder/f"count_{days}.json",lambda: req(s,host,"count",filt,"count"))
        print("survey",host,flush=True)
    with contextlib.closing(Arti(args.exe,args.state/"survey")) as s:
        parallel(RELAYS,measure)


def startup(args):
    for pair in range(1,6):
        folder = args.state/f"startup_{pair}"
        for mode in ("cold","warm"):
            path = args.evidence/f"startup_{pair}_{mode}.json"
            if path.exists():
                continue
            if mode=="cold" and folder.exists():
                raise RuntimeError(f"unmeasured cold directory already exists: {folder}")
            with contextlib.closing(Arti(args.exe,folder)) as s:
                rows = parallel(RELAYS, lambda h: req(s,h,"first",{"kinds":[30402],"limit":1},"first"))
                good = [r for r in rows if r["result"].get("events",0)>0]
                best = min(good,key=lambda r:r["result"]["process_to_response_ms"]) if good else None
                store(path,{"mode":mode,"pair":pair,"first_process_ms":best["result"]["process_to_response_ms"] if best else None,
                            "first_relay":best["relay"] if best else None,"rows":rows})
            print("startup",pair,mode,flush=True)


def control(args):
    primary=args.evidence
    args.evidence=primary/"control"
    # Preserve the first run and all errors; remeasure declared limits after the
    # HTTP reader gained explicit flushing and content-length completion.
    survey(args)
    host="relay.floonet.dev"
    owner=load(primary/host/"public_bundle.json")["owner"]
    folder=args.evidence/host
    clean=record(folder/"gift_without_expiration.json",lambda: json.loads(
        subprocess.check_output([args.exe,"prepare-gift",owner],timeout=30,creationflags=WINDOWS)))
    with contextlib.closing(Arti(args.exe,args.state/"gift-control")) as s:
        record(folder/"publish_gift.json",lambda: publish(s,host,clean))
        record(folder/"gift_inbox.json",lambda: observed(s,host,"gift",
            {"kinds":[1059],"#p":[owner],"limit":6},[clean["id"]]))


def standard_gift(args):
    host="relay.floonet.dev"
    folder=args.evidence/"control"/host
    b=load(args.evidence/host/"public_bundle.json")
    with contextlib.closing(Arti(args.exe,args.state/"standard-gift")) as s:
        row=record(folder/"standard_gift_submit.json",lambda: s.call(host,"standard_gift",b["listings"][0]))
        gift=row["result"].get("generated_gift")
        if gift:
            record(folder/"standard_gift_inbox.json",lambda: observed(s,host,"gift",
                {"kinds":[1059],"#p":[b["owner"]],"limit":6},[gift["id"]]))


@contextlib.contextmanager
def single_runner(path):
    path.parent.mkdir(parents=True,exist_ok=True)
    with path.open("a+b") as lock:
        if os.name=="nt":
            import msvcrt
            lock.seek(0)
            msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
        else:
            import fcntl
            fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        yield


if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("action",choices=["monitor","resume","survey","startup","control","standard_gift"])
    parser.add_argument("--exe",type=Path,required=True)
    parser.add_argument("--state",type=Path,required=True)
    parser.add_argument("--evidence",type=Path,required=True)
    opts=parser.parse_args()
    lock_name="monitor" if opts.action=="resume" else opts.action
    with single_runner(opts.state/f"{lock_name}.lock"):
        globals()[opts.action](opts)
