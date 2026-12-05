"""Prove that delivery continues in the APK's :core service with its window detached."""
import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import queue
import re
import secrets
import subprocess
import sys
import tempfile
import threading
import time

from fault_relay import Relay
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from check_import_and_sync import Host
from check_loopback_chat import wait_for

ADB = Path(r"C:\DHW\.toolchain\android-sdk\platform-tools\adb.exe")
SERIAL = "emulator-5584"
PKG = "org.grinsight.fly.serviceqa"
HOST = Path(r"C:\DHW\GrinFlySight\Проверки\0.5.1\аудит-Tor\target\release\fly-paycore-host.exe")
MAIL = Path(r"C:\DHW\gs-lint\r49-rel\target-mailbox\debug\fly-mailbox.exe")
CMD = [str(ADB), "-s", SERIAL]

def adb(*args):
    return subprocess.run([*CMD, *map(str,args)], encoding="utf-8", errors="replace", capture_output=True, timeout=70, check=True).stdout.strip()

def ui_foreground():
    return bool(re.search(r'topResumedActivity=.*org\.grinsight\.fly\.serviceqa/org\.grinsight\.fly\.FlyActivity', adb("shell","dumpsys","activity","activities")))

def net():
    state=adb("shell","dumpsys","connectivity")
    active=re.search(r"Active default network: (\d+)",state)
    if not active: return ""
    agent=re.search(r"NetworkAgentInfo\{network\{"+active[1]+r"\}[^\n]*?ni\{(\w+)",state)
    return agent[1] if agent else ""

def service_family():
    state=adb("shell","ps","-A","-o","USER,PID,PPID,NAME")
    rows=[line.split(None,3) for line in state.splitlines()[1:]]
    core=next(r for r in rows if r[-1]==PKG+":core")
    host=next(r for r in rows if r[2]==core[1] and "fixture_host" in r[-1])
    mail=next(r for r in rows if r[2]==host[1] and "mailbox" in r[-1])
    assert core[0]==host[0]==mail[0] and core[0].startswith("u0_a")
    return core[1],host[1],mail[1]

def run(apk, doze=False):
    avd=adb("emu","avd","name").splitlines()[0]
    assert avd=="GrinFaults", "this test requires the isolated GrinFaults AVD"
    assert not adb("shell","pm","list","packages",PKG), "remove only the previous serviceqa test install before repeating"
    relay=Relay()
    with ExitStack() as stack:
        stack.callback(relay.close)
        print(adb("install","-t","-g",str(apk)),flush=True)
        stack.callback(adb,"uninstall",PKG)
        adb("shell","svc","wifi","enable")
        wait_for("no Wi-Fi before the test",lambda:net()=="WIFI",45)
        temp=Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="service-recipient-")))
        recipient=stack.enter_context(Host(HOST,None,temp,dict(os.environ,LOCALAPPDATA=str(temp),APPDATA=str(temp)),extra_args=("--transport",MAIL,"--relay",f"ws://127.0.0.1:{relay.port}","--nostr-direct-chat")))
        password=secrets.token_urlsafe()
        recipient.call("host.profile.create",{"network":"test","password":password})
        recipient.call("host.unlock",{"password":password})
        recipient.call("host.connection",{"action":"direct","consent":True})
        pub=recipient.call("paycore.identity.create")["public"]
        addr=recipient.call("paycore.address")["address"]
        with relay.gate: relay.cut=True
        proc=subprocess.Popen([*CMD,"shell","am","instrument","-w","-r","-e","port",str(relay.port),"-e","peer",pub,"-e","address",addr,PKG+"/org.grinsight.qa.ServiceDelivery"],stdout=subprocess.PIPE,stderr=subprocess.STDOUT,encoding="utf-8",errors="replace")
        stack.callback(proc.terminate)
        lines=queue.Queue()
        def read():
            for line in proc.stdout: lines.put(line.strip())
            lines.put(None)
        threading.Thread(target=read,daemon=True).start()
        def result(name,timeout):
            limit=time.monotonic()+timeout
            while time.monotonic()<limit:
                line=lines.get(timeout=limit-time.monotonic())
                if line is None: raise AssertionError("instrumentation stopped before "+name)
                if name+"=" in line: return line.split(name+"=",1)[1]
                if any(s in line for s in ("fixture_error=","INSTRUMENTATION_FAILED","shortMsg=","Error:")):
                    raise RuntimeError(line)
            raise TimeoutError(name)
        print("Android Wi-Fi multicast:",result("multicast",225),flush=True)
        key,address=result("synthetic_contact",20).split()
        recipient.call("paycore.contacts.add",{"key":key,"name":"Android QA","address":address})
        msg=result("client_detached",35)
        assert relay.interrupted.wait(37), "relay did not receive the first write"
        foreground=ui_foreground()
        if not foreground:
            current=[line.strip() for line in adb("shell","dumpsys","activity","activities").splitlines() if "topResumedActivity" in line]
            raise AssertionError("expected test activity in foreground: "+str(current))
        assert net()=="WIFI", "Wi-Fi was not the selected route when the first envelope was sent"
        wifi=adb("shell","ip","route","get","10.0.2.2").splitlines()[0]
        assert "dev wlan" in wifi
        with relay.gate: assert len(relay.events)==1 and not relay.acks
        family=service_family()
        print("Before HOME: APK foreground, Wi-Fi, first EVENT stored, ACK withheld. Core/host/mailbox PIDs:",*family,flush=True)
        print("Wi-Fi guest route:",wifi,flush=True)
        adb("shell","input","keyevent","KEYCODE_HOME")
        wait_for("activity still in foreground",lambda:not ui_foreground(),15)
        adb("shell","svc","data","enable")
        adb("shell","svc","wifi","disable")
        stack.callback(adb,"shell","svc","wifi","enable")
        wait_for("mobile data not selected",lambda:net() in ("MOBILE","CELLULAR"),45)
        mobile=adb("shell","ip","route","get","10.0.2.2").splitlines()[0]
        assert "dev wlan" not in mobile and " dev " in mobile and service_family()==family
        if doze:
            with ExitStack() as idle:
                adb("shell","dumpsys","battery","unplug")
                idle.callback(adb,"shell","dumpsys","battery","reset")
                idle.callback(adb,"shell","dumpsys","deviceidle","unforce")
                adb("shell","dumpsys","deviceidle","force-idle","deep")
                assert adb("shell","cmd","deviceidle","get","deep") == "IDLE"
                with relay.gate: assert not relay.acks
            assert adb("shell","cmd","deviceidle","get","deep") != "IDLE"
            print("Android entered and exited deep device idle while the receipt was outstanding",flush=True)
        with relay.gate: assert not relay.acks; relay.offline=False
        def received():
            with relay.gate:
                if not relay.acks:return False
            rows=recipient.call("paycore.messages.list",{"key":key})["messages"]
            assert len(rows)<=1
            return len(rows)==1 and rows[0]["id"]==msg and rows[0]["dir"]=="in" and rows[0]["text"]=="Service receipt fixture"
        wait_for("no receipt and matching inbound while APK backgrounded",received,75)
        assert not ui_foreground() and service_family()==family
        with relay.gate:
            assert len(relay.events)==1 and sum(relay.writes.values())>=2
            print("Background delivery: MOBILE, same :core family, writes="+str(sum(relay.writes.values()))+", unique signed envelopes=1, incoming rows=1, relay ACK issued",flush=True)
        print("Mobile guest route:",mobile,flush=True)
        adb("shell","am","start","-n",PKG+"/org.grinsight.fly.FlyActivity")
        # Instrumentation verifies the real onPause and onResume callbacks before
        # returning the journal result. Android may stop the process immediately
        # after finish(), so an external foreground snapshot here is racy.
        proof=result("service_delivery",110)
        prefix="one acknowledged outgoing row on "
        assert proof.startswith(prefix), "sender journal did not confirm a unique acknowledged row"
        actual=set(proof[len(prefix):].split(","))
        expected={re.search(r"src (\S+)",route).group(1) for route in (wifi,mobile)}
        assert len(expected)==2 and expected.issubset(actual), "app UID did not send from both network addresses"
        print("Test APK uplink socket addresses (after successful writes):",", ".join(sorted(actual)),flush=True)
        assert proc.wait(timeout=15)==0
        print("PASS: app-owned socket reattached, one outgoing relay_accepted, one incoming. Service and native binaries run as the APK UID.",flush=True)

if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("apk",type=Path)
    p.add_argument("--doze",action="store_true",help="Exercise device-idle exit before allowing the relay receipt")
    args=p.parse_args()
    run(args.apk,args.doze)
