"""GSZKR 0.4.7 Mainnet acceptance via the stock fly-chain v17 pipe.
Creates a new isolated chain only, never opens a wallet. No posting or serving.
"""
import argparse
import ctypes as c
import datetime as dt
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import shutil
import struct
import subprocess
import threading
import time

REPO = Path(__file__).resolve().parents[4]

GENESIS = bytes.fromhex("40adad0aec27797b48840aa9e00472015c21baea118ce7a2ff1a82c0f8f5bf82")
MATCH = ("a", "a_hash", "live_a", "mmr_size", "output_set", "output_root",
         "output_pmmr_root", "bitmap_root", "range_proof_root")
EXT = [("gsz","file","m3"), ("gsk51","kernel","m51"),
       ("gskpoint","m5","m5"), ("gsrpoint","range","m6")]

def require(ok, reason):
    if not ok:
        raise ValueError(reason)

def sha(path):
    out = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1048576), b""):
            out.update(chunk)
    return out.hexdigest()

def bundle(kit, height):
    data = {"action":"import_zerorisk", "expected_kind":"gspair51"}
    for ext, key, name in EXT:
        path = kit / "points" / str(height) / f"GrinSight-Mainnet-{height}.{ext}"
        data[key+"_path"] = str(path)
        data[name+"_sha256"] = sha(path)
        if height == 4149868:
            src = REPO / "Source/chain/fly-chain/src/node" / path.name
            require(sha(src) == data[name+"_sha256"], "built-in mismatch: "+ext)
    return data

def save(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=True)+"\n", encoding="utf-8")

def utc():
    return dt.datetime.now(dt.timezone.utc).isoformat(timespec="milliseconds")

def hello(directory):
    name = str(directory).encode("utf-8")
    # Native sync only. No transaction permission, named peers or bridges.
    return bytes([17,1])+GENESIS+b"\0"+struct.pack("<H",len(name))+name+struct.pack("<HIHBBB",0,900,0,1,0,0)

def decode_status(body):
    pos = 0
    def take(fmt):
        nonlocal pos
        val = struct.unpack_from("<"+fmt,body,pos)
        pos += struct.calcsize("<"+fmt)
        return val[0] if len(val)==1 else val
    def tip():
        if not take("B"):
            return None
        n,h = take("Q32s")
        return [n,h.hex()]
    result = dict(level=take("B"),tip=tip(),selected=tip(),time=take("Q") if take("B") else None,
                  k=take("Q"),authenticated=take("B"),provisional=take("B"))
    require(pos == len(body),"status length")
    return result

def resources(proc):
    if os.name != "nt":
        return {}
    handle = c.c_void_p(int(proc._handle))
    mem = (c.c_size_t * 12)()
    c.cast(mem,c.POINTER(c.c_uint32))[0] = c.sizeof(mem)
    times = (c.c_uint64 * 4)()
    if not c.windll.psapi.GetProcessMemoryInfo(handle,mem,c.sizeof(mem)):
        return {}
    result = dict(rss=mem[2],peak_rss=mem[1])
    if c.windll.kernel32.GetProcessTimes(handle,*(c.byref(times,8*i) for i in range(4))):
        result["cpu_ms"] = (times[2]+times[3])//10000
    return result

class Pipe:
    def __init__(self, exe, out, control):
        env = {k:v for k,v in os.environ.items() if not k.upper().startswith(("GRINSIGHT_", "FLY_"))}
        for key in ["HOME","USERPROFILE","APPDATA","LOCALAPPDATA","TEMP","TMP","XDG_CACHE_HOME","XDG_DATA_HOME"]:
            d = out / "sandbox" / key
            d.mkdir(parents=True,exist_ok=True)
            env[key] = str(d)
        if control:
            env["GRINSIGHT_M6_CONTROL"]="1"
        self.proc = subprocess.Popen([str(exe)], cwd=out, env=env, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, creationflags=getattr(subprocess,"CREATE_NO_WINDOW",0))
        self.q = queue.Queue(maxsize=2)
        threading.Thread(target=self.reader, daemon=True).start()

    def reader(self):
        try:
            while True:
                size, = struct.unpack("<I", self.proc.stdout.read(4))
                if not 1 <= size <= 4194304:
                    break
                frame = self.proc.stdout.read(size)
                if len(frame) != size:
                    break
                self.q.put((frame[0], frame[1:]))
        except (OSError,ValueError,struct.error):
            pass
        self.q.put((0,b""))

    def call(self, tag, body=b"", timeout=60):
        self.proc.stdin.write(struct.pack("<IB", len(body)+1, tag) + body)
        self.proc.stdin.flush()
        try:
            answer = self.q.get(timeout=timeout)
        except queue.Empty:
            raise TimeoutError(f"pipe timeout on {tag}")
        require(answer[0],f"chain pipe closed, exit={self.proc.poll()}")
        return answer

    def checkpoint(self, data):
        tag,b = self.call(10, json.dumps(data).encode(), 240 if data["action"]=="import_zerorisk" else 30)
        if tag == 0x87:
            return {"error":redact(b.decode(errors="replace"))}
        require(tag == 0x8d, "checkpoint response tag")
        return json.loads(b)

    def close(self):
        try:
            self.proc.stdin.close() # Clean EOF => stop and join on owner.
        except OSError:
            pass
        return self.proc.wait(timeout=180)

def redact(text):
    return re.sub(r"(?i)[a-z]:[\\/].*|\b(?:\d+\.){3}\d+(?::\d+)?", "[redacted]", text)[:350]

def safe(data):
    if isinstance(data,dict):
        return {k:safe(v) for k,v in data.items() if not k.endswith(("path","address","addresses","retired_points","dir"))}
    if isinstance(data,list):
        return [safe(v) for v in data]
    return redact(data) if isinstance(data,str) else data

def check_snapshot(status, snap, control, external):
    acc = snap.get("acceptance") or {}
    h = acc.get("headers") or {}
    a = acc.get("archive") or {}
    b = acc.get("blocks") or {}
    g = snap.get("gpu_point") or {}
    m = g.get("m5") or {}
    ranges = snap.get("ranges") or {}
    r = ranges.get("local_m6") or {}
    native = r.get("control") or {}
    if external and r.get("r")!=external:
        return False  # The built-in R can finish while the new receipt is pending.
    require(r.get("stage")!="refused","M6 refused: "+str(r.get("reason")))
    if native.get("stage")=="verified":
        for k in MATCH:
            require(r.get(k) is not None and r[k]==native.get(k), "native mismatch "+k)
        require(native["count"]==r["live_a"],"incomplete native coverage")
    if not h or not b or not a or not snap.get("verified_cursor"):
        return False
    tip = [h["height"],h["hash"]]
    cur = snap["verified_cursor"]
    if not (status["level"] == 2 and status["selected"]==status["tip"]==tip
            and status["authenticated"] and not status["provisional"]
            and tip == [cur[0],bytes(cur[1]).hex()] == [b["height"],b["hash"]]
            and acc["caught_up"] and not acc["switch_pending"] and not acc["recovering"]
            and b["at_tip"] and a["complete"] and a["height"]==b["base"]
            and g.get("archive_bound") and m.get("sum_status")=="verified"
            and m.get("verified_height")==h["height"] and m.get("sum_hash")==h["hash"]
            and ranges.get("ready") and not snap.get("archive_storage_error")
            and not snap.get("coinbase_maturity_failure")):
        return False
    if r.get("stage")!="verified" or (control and native.get("stage")!="verified"):
        return False
    require(r["a"]==a["height"] and r["a_hash"]==a["hash"] and r["r"]<r["a"],"M6 archive")
    require(r["policy"]=="optional" and r["verified"]+r["kept"]==r["live_a"],"M6 accounting")
    require(r["live_r"]==r["kept"]+r["spent"] and
            r["leaves_a"]-r["leaves_r"]==r["verified"]+r["spent_new"],"M6 delta")
    require(r["mmr_size"]==a["header"]["output_size"] and r["output_root"]==a["header"]["output_root"]
            and r["range_proof_root"]==a["header"]["rangeproof_root"],"M6 header roots")
    require(ranges.get("receipt_height") is None,"local coverage is not a new receipt")
    if not external:
        require(r["r"]==4149868==acc["boundary"]["height"] and r["r_hash"]==acc["boundary"]["hash"],"wrong base")
    else:
        require(acc["boundary"]["height"]==4149868,"unavailable historical tally unexpectedly promoted H")
    return True

def run(args, out, phase, previous):
    control = phase=="cold" and not args.no_control
    external = args.import_height or (args.expect_height if args.gszkr_port else None)
    start = time.monotonic()
    last = None
    first = None
    injected = False
    decided = not external or phase=="restart"
    elapsed = lambda: round(1000*(time.monotonic()-start))
    profile = out / "chain"
    log = (out / (phase+".jsonl")).open("a",encoding="utf-8")
    def record(event, **data):
        obj = dict(event=event,utc=utc(),elapsed_ms=elapsed(),**safe(data))
        print(json.dumps(obj,separators=(",",":")),file=log,flush=True)
        return obj
    pipe = Pipe(args.exe,out,control)
    record("spawn",pid=pipe.proc.pid,control=control)
    try:
        require(pipe.call(16,hello(profile),timeout=900)==(0x90,b"\x11"),"bad handshake")
        record("ready")
        next_due = args.timeout
        progress = None
        while elapsed()<next_due*1000:
            if (out/"STOP").exists():
                raise InterruptedError("STOP requested")
            request = dict(action="status",acceptance=True)
            if previous:
                request["reference_height"] = previous["height"]
            elif external:
                request["reference_height"] = external
            snap = pipe.checkpoint(request)
            tag,payload = pipe.call(1)
            require(tag==0x81,"status tag")
            w = decode_status(payload)
            acc = snap.get("acceptance") or {}
            h = acc.get("headers") or {}
            a = acc.get("archive") or {}
            b = acc.get("blocks") or {}
            r = (snap.get("ranges") or {}).get("local_m6") or {}
            native = r.get("control") or {}
            # Test the missing historical tally only after the normal initial
            # selection. A still-pending selection has a different decision.
            if (external and not injected and phase=="cold" and acc.get("boundary")
                    and a.get("complete") and b.get("height",0) >= external and not acc["switch_pending"]
                    and w["level"]==2 and w["authenticated"] and not w["provisional"]
                    and acc["caught_up"] and b.get("at_tip") and not acc["recovering"]):
                injection = bundle(args.kit, args.import_height) if args.import_height else dict(
                    action="gszkr",mode="receive",sources=["127.0.0.1:"+str(args.gszkr_port)])
                result = pipe.checkpoint(injection)
                save(out/"external.json", record("external",requested=external,answer=result))
                if args.import_height:
                    require("history_unavailable" in result.get("error","")
                            and "M6 local check pending" in result["error"],"unexpected import decision")
                    decided = True
                else:
                    require(result.get("mode")=="receive","loopback source unavailable")
                injected = True
            if acc and external:
                panel = pipe.checkpoint(dict(action="gszkr"))
                require(not panel.get("serving"),"unexpected sharing")
                snap["gszkr"] = panel
                if injected and not decided and panel.get("phase")=="history_unavailable":
                    save(out/"external-decision.json",record("external_decision",answer=panel))
                    decided = True
            last = record("sample",wallet=w,status=snap,**resources(pipe.proc))
            summary = [h.get("height"),acc.get("peers"),a.get("done"),a.get("segments"),b.get("height"),
                       r.get("stage"),r.get("remaining"),native.get("stage"),native.get("remaining"),w["level"]]
            if summary != progress or not h:
                print(phase,elapsed(),*summary,flush=True)
                progress = summary
            if decided and check_snapshot(w,snap,control,external):
                if external and not previous:
                    require((acc.get("reference") or {}).get("hash")==r["r_hash"],"external R not on selected chain")
                    if args.baseline:
                        for k in MATCH:
                            require(args.baseline.get(k) is not None and args.baseline[k]==r.get(k),
                                    "external mismatch with original native pass "+k)
                if not first:
                    if previous:
                        ref = acc.get("reference") or {}
                        require(ref.get("hash")==previous["hash"] and ref.get("work")==previous["work"],"restart branch changed")
                        require(a["kept"]>0, "restarted without saved PIBD")
                        prior = json.loads((out/args.restart_from).read_text())["status"]
                        require(a["header"]==prior["acceptance"]["archive"]["header"],"archive changed: rerun native control")
                        for k in (*MATCH,"r","r_hash"):
                            require(r.get(k)==prior["ranges"]["local_m6"].get(k),"restart mismatch "+k)
                    next_due = elapsed()/1000+args.next_timeout
                if not first or (h["hash"]!=first["hash"] and (h["height"]!=first["height"]+1 or h["prev"]!=first["hash"])):
                    if first:
                        record("new_baseline",before=first,after=h)
                    first = h
                    save(out/(phase+"-ready.json"),last)
                    print(phase,"verified",json.dumps(h),flush=True)
                    if args.import_recheck:
                        # This separate import test has a completed parent. No
                        # extra block is claimed or recorded for its copies.
                        return h
                elif h["height"]==first["height"]+1:
                    require(h["prev"]==first["hash"] and h["work"]>first["work"],"next block not linked")
                    save(out/(phase+"-next.json"),last)
                    print(phase,"next",json.dumps(h),flush=True)
                    return h
            time.sleep(args.interval)
        raise TimeoutError("next block" if first else "verified state")
    finally:
        if last:
            save(out/(phase+"-last.json"),last)
        code = pipe.close()
        size = sum(p.stat().st_size for p in profile.rglob("*") if p.is_file())
        end = record("stopped",exit=code,database_bytes=size)
        save(out/(phase+"-stop.json"),end)
        log.close()
        require(code==0,"chain exit "+str(code))

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--exe",type=Path,required=True)
    p.add_argument("--lab",type=Path,required=True,help="existing directory for isolated empty runs")
    p.add_argument("--kit",type=Path,required=True,help="GSZKR 0.4.7 reference points")
    p.add_argument("--run",required=True)
    p.add_argument("--phase",choices=["both","cold","restart"],default="both")
    p.add_argument("--interval",type=float,default=2.0)
    p.add_argument("--timeout",type=int,default=3600)
    p.add_argument("--next-timeout",type=int,default=900)
    p.add_argument("--no-control",action="store_true")
    p.add_argument("--reuse",help="external point test only, from a stopped successful native run")
    p.add_argument("--import-recheck",action="store_true",
                   help="only recheck file/loopback import and reopen after a completed live run")
    p.add_argument("--build",default="release")
    g=p.add_mutually_exclusive_group()
    g.add_argument("--import-height",choices=[4149903,4149904],type=int)
    g.add_argument("--gszkr-port",type=int)
    p.add_argument("--expect-height",type=int,choices=[4149903,4149904],default=4149903)
    args=p.parse_args()
    require(args.timeout>0 and args.next_timeout>0,"positive timeout")
    require(re.fullmatch("[A-Za-z0-9_-]{1,64}",args.run),"invalid run name")
    require(args.gszkr_port is None or 0<args.gszkr_port<65536,"port")
    require(0.2<=args.interval<=60,"interval")
    args.exe = args.exe.resolve(strict=True)
    args.kit = args.kit.resolve(strict=True)
    out = args.lab.resolve(strict=True) / ("live-"+args.run)
    require(out.resolve()==out,"unexpected link")
    digest = sha(args.exe)
    args.baseline = None
    if args.phase!="restart":
        require(not args.import_recheck or args.reuse,"recheck requires a completed live run")
        points = {k:v for k,v in bundle(args.kit, 4149868).items() if k.endswith("_sha256")}
        out.mkdir()
        if args.reuse:
            require((args.import_height or args.gszkr_port) and args.no_control,
                    "the main cold run must start empty")
            require(re.fullmatch("[A-Za-z0-9_-]{1,64}",args.reuse),"invalid parent")
            origin = out.parent / ("live-"+args.reuse)
            require((origin/"chain").resolve()==origin/"chain","linked parent")
            parent = json.loads((origin/"build.json").read_text())
            require(parent["sha256"]==digest and not parent["no_control"] and not parent.get("reuse"),
                    "different build or incomplete parent")
            require(json.loads((origin/"restart-stop.json").read_text())["exit"]==0,"parent is not stopped")
            baseline = json.loads((origin/"cold-next.json").read_text())
            require(check_snapshot(baseline["wallet"],baseline["status"],True,False),"unverified parent")
            resumed = json.loads((origin/"restart-next.json").read_text())
            require(check_snapshot(resumed["wallet"],resumed["status"],False,False),"unverified parent restart")
            for stage, following in (("cold",baseline),("restart",resumed)):
                before = json.loads((origin/(stage+"-ready.json")).read_text())["status"]["acceptance"]["headers"]
                after = following["status"]["acceptance"]["headers"]
                require(after["height"]==before["height"]+1 and after["prev"]==before["hash"]
                        and after["work"]>before["work"],"parent next block")
            args.baseline = baseline["status"]["ranges"]["local_m6"]["control"]
            for f in (origin/"chain").rglob("*"):
                require(not f.is_symlink() and f.resolve()==f and (f.is_dir() or f.is_file()),"linked data")
            shutil.copytree(origin/"chain",out/"chain")
        else:
            (out/"chain").mkdir()
        head = subprocess.check_output(["git","-C",str(REPO),"rev-parse","HEAD"],text=True).strip()
        dirty = subprocess.check_output(["git","-C",str(REPO),"status","--porcelain","--","Source/chain","Source/vendor/grin"])
        save(out/"build.json",dict(utc=utc(),build=args.build,commit=head,dirty=bool(dirty),sha256=digest,
             built_in=points,import_height=args.import_height,gszkr_port=args.gszkr_port,
             expect_height=args.expect_height,no_control=args.no_control,reuse=args.reuse,import_recheck=args.import_recheck))
        run(args,out,"cold",None)
    if args.phase!="cold":
        init = json.loads((out/"build.json").read_text())
        require(init["sha256"]==digest and (out/"chain").resolve()==out/"chain","restart identity")
        require(json.loads((out/"cold-stop.json").read_text())["exit"]==0,"cold not stopped cleanly")
        args.import_height, args.gszkr_port = init["import_height"], init["gszkr_port"]
        args.expect_height=init.get("expect_height",4149903)
        args.import_recheck = init.get("import_recheck",False)
        require(not args.import_recheck or (init.get("reuse") and (args.import_height or args.gszkr_port)),
                "invalid import recheck")
        args.restart_from = "cold-ready.json" if args.import_recheck else "cold-next.json"
        previous = json.loads((out/args.restart_from).read_text())["status"]["acceptance"]["headers"]
        run(args,out,"restart",previous)

if __name__=="__main__":
    main()
