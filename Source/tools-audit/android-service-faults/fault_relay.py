import json, threading
from websockets.sync.server import serve
from websockets.exceptions import ConnectionClosed

class Relay:
    def __init__(self):
        self.gate = threading.RLock()
        self.subs={}; self.events={}; self.writes={}; self.acks={}
        self.cut = False; self.offline = False
        self.interrupted = threading.Event()
        self.server=serve(self.handle,'127.0.0.1',0,open_timeout=5,close_timeout=2)
        self.port=self.server.socket.getsockname()[1]
        self.thread=threading.Thread(target=self.server.serve_forever,daemon=True)
        self.thread.start()
    def close(self):
        self.server.shutdown()
        self.thread.join(5)
    def handle(self,ws):
        try:
            with self.gate:
                offline=self.offline
                if not offline: self.subs[ws]={}
            if offline: return
            for raw in ws:
                msg=json.loads(raw)
                if msg[0]=='REQ':
                    _,sub, *filters=msg
                    with self.gate:
                        self.subs[ws][sub]=filters
                        recent=[e for e in self.events.values() if self.match(filters,e)]
                    for ev in recent: ws.send(json.dumps(['EVENT',sub,ev]))
                    ws.send(json.dumps(['EOSE',sub]))
                elif msg[0]=='CLOSE':
                    with self.gate: self.subs[ws].pop(msg[1],None)
                elif msg[0]=='EVENT':
                    ev=msg[1]; eid=ev['id']
                    with self.gate:
                        self.writes[eid]=self.writes.get(eid,0)+1
                        self.events[eid]=ev
                        should_cut=self.cut
                        if should_cut:
                            self.cut=False; self.offline=True
                        listeners=list(self.subs)
                        notify=[(r,s) for r,subs in self.subs.items() for s,flt in subs.items() if self.match(flt,ev)]
                    if should_cut:
                        self.interrupted.set()
                        for conn in listeners:
                            try: conn.close()
                            except ConnectionClosed: pass
                        return
                    with self.gate: self.acks[eid]=self.acks.get(eid,0)+1
                    ws.send(json.dumps(['OK',eid,True,'']))
                    for conn,sub in notify:
                        try: conn.send(json.dumps(['EVENT',sub,ev]))
                        except ConnectionClosed: pass
        except ConnectionClosed: pass
        finally:
            with self.gate: self.subs.pop(ws,None)
    @staticmethod
    def match(filters,ev):
        for f in filters:
            if f.get('kinds') and ev['kind'] not in f['kinds']: continue
            if f.get('#p') and not any(v[0]=='p' and v[1] in f['#p'] for v in ev['tags']): continue
            return True
        return False

