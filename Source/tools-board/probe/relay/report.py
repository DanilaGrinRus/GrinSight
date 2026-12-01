"""Summarize persisted public samples. Can run while the +24 h timer is pending."""
import argparse
import datetime as dt
import json
import statistics
from pathlib import Path
from measure import RELAYS


def row(path):
    if not path.exists():
        return {}
    return json.loads(path.read_text(encoding="utf-8"))


def cell(value):
    if value is None:
        return "—"
    if isinstance(value, (dict,list,bool)):
        value=json.dumps(value,ensure_ascii=False,separators=(",",":"))
    return str(value).replace("|","\\|").replace("\n"," ").replace("\r"," ")


def table(lines, columns, rows):
    lines.append("| "+" | ".join(columns)+" |")
    lines.append("|"+"---|"*len(columns))
    for r in rows:
        lines.append("| "+" | ".join(cell(v) for v in r)+" |")
    lines.append("")


def reason(res):
    if "error" in res:
        return res["error"]
    for frame in res.get("frames",[]):
        if frame[0] == "CLOSED":
            return str(frame[2])[:160]
        if frame[0] == "OK" and len(frame)>3 and not frame[2]:
            return str(frame[3])[:160]
        if frame[0]=="AUTH":
            return "AUTH"
    return res.get("end")


def ack(data):
    if not data:
        return "ожидание"
    return "OK true" if data.get("ack") is True else (reason(data["result"]) or "без OK")


def presence(data):
    if not data:
        return "ожидание"
    readings=list(data.get("observed",{}).values())
    if readings and all(v=="inconclusive" for v in readings):
        return reason(data["result"]) or "нет данных"
    return ", ".join(readings)


def render(root):
    lines=["# Журнал измерений релеев","",f"Состояние сырых записей на {dt.datetime.now(dt.timezone.utc).isoformat(timespec='seconds')}.","",
           "Три штатных релея дополнены Primal (публичный клиент), Nostr.Band (поиск), "
           "Snort (публичный клиент) и nostr.mom (открытый универсальный релей). "
           "Измерения относятся к указанным запросам и выходам Tor.","",
           "## З1. Документы NIP-11",""]
    def survey_sample(host,name):
        control=root/"control"/host/name
        return row(control if control.exists() else root/host/name)
    keys=["max_message_length","max_subscriptions","max_limit","max_event_tags","max_content_length",
          "min_pow_difficulty","auth_required","payment_required","restricted_writes","created_at_lower_limit",
          "created_at_upper_limit","retention"]
    docs=[]
    for host in RELAYS:
        res=survey_sample(host,"nip11.json").get("result",{})
        doc=res.get("document")
        valid=isinstance(doc,dict) and res.get("http_status")==200
        limitation=(doc.get("limitation") or {}) if valid else {}
        docs.append([host,res.get("http_status") or res.get("error"),*[limitation.get(k) if k!="retention" else
                     (doc.get("retention") if valid else None) for k in keys]])
    table(lines,["Релей","HTTP",*keys],docs)
    lines.extend(["## З2. Синтетические события","",
        "В каждой строке #t ищет оба объявления, #a — второе. Результат отсутствия требует ответа EOSE. "
        "Точное время каждого запроса хранится в его JSON.",""])
    receipts=[]
    for host in RELAYS:
        folder=root/host
        receipts.append([host,*[ack(row(folder/f"publish_{x}.json")) for x in ("listing","linked","descriptor","gift")],
                         presence(row(folder/"gift_inbox.json"))])
    table(lines,["Релей","Объявление","Объявление с #a","Запись доски","NIP-17 запись","NIP-17 чтение"],receipts)
    control=root/"control"/"relay.floonet.dev"
    if (control/"publish_gift.json").exists():
        lines.extend(["Для Floonet повторён контроль NIP-17 без необязательного expiration. "
                      f"Запись — {ack(row(control/'publish_gift.json'))}. "
                      f"Чтение точного подписанного конверта — {presence(row(control/'gift_inbox.json'))}.",""])
    if (control/"standard_gift_submit.json").exists():
        receipt=row(control/"standard_gift_submit.json")
        res=receipt["result"]
        gift=res.get("generated_gift") or {}
        oks=[f for f in res.get("frames",[]) if len(f)>2 and f[:2]==["OK",gift.get("id")]]
        receipt["ack"]=oks[0][2] if oks else None
        lines.extend(["Для стандартной NIP-17 обёртки на тот же тестовый ключ с единственным открытым тегом p "
                      f"запись — {ack(receipt)}. Чтение — {presence(row(control/'standard_gift_inbox.json'))}.",""])
    reads=[]
    for host in RELAYS:
        folder=root/host
        for when in (60,3600,86400):
            t=row(folder/f"read_{when}_tag.json")
            a=row(folder/f"read_{when}_board.json")
            i=row(folder/f"read_{when}_id.json")
            reads.append([host,when,round(t["actual_after_s"],1) if t else None,presence(t),presence(a),presence(i)])
    table(lines,["Релей","План, с","#t через, с","#t","#a","ID"],reads)
    deletes=[]
    for host in RELAYS:
        f=root/host
        deletes.append([host,*[ack(row(f/f"delete_{x}.json")) for x in ("listing","linked")],
                        *[presence(row(f/f"after_delete_{x}.json")) for x in ("tag","board","id")]])
    table(lines,["Релей","NIP-09 1","NIP-09 2","#t после","#a после","ID после"],deletes)
    lines.extend(["## З3. Широкие запросы kind 30402","",
                  "Байты обозначают текст входящих кадров WebSocket. Время включает установку соединения. "
                  "Счётчик #grin относится к полученным валидным событиям. Ограниченные выборки "
                  "не дают полного числа #grin у релея.",""])
    wide=[]
    for host in RELAYS:
        for days in (7,14,30):
            data=survey_sample(host,f"wide_{days}.json")
            res=data.get("result",{})
            control_doc=row(root/"control"/host/"nip11.json").get("result",{}).get("document")
            cnt=survey_sample(host,f"count_{days}.json").get("result",{})
            if isinstance(control_doc,dict) and 45 not in control_doc.get("supported_nips",[]):
                cnt={"error":"NIP-45 отсутствует в декларации"}
            count=next((f[2].get("count") for f in cnt.get("frames",[]) if f[0]=="COUNT" and len(f)>2 and isinstance(f[2],dict)),None)
            wide.append([host,days,data.get("request",[None,None,{}])[2].get("limit"),data.get("limit_origin"),
                         res.get("events"),res.get("bytes"),res.get("verified_event_frame_bytes"),res.get("grin"),
                         round(data["finish"]-data["start"],1) if data else None,reason(res),count if count is not None else reason(cnt)])
    table(lines,["Релей","Дней","Лимит","Источник лимита","События","Байт всего","Байт событий","#grin","Секунды","Конец","COUNT"],wide)
    lines.extend(["## З5. Запуск отдельного клиента",""])
    timings=[]
    for pair in range(1,6):
        cold=row(root/f"startup_{pair}_cold.json")
        warm=row(root/f"startup_{pair}_warm.json")
        timings.append([pair,cold.get("first_process_ms"),cold.get("first_relay"),warm.get("first_process_ms"),warm.get("first_relay")])
    table(lines,["Пара","Холодный, мс","Релей","Повторный, мс","Релей"],timings)
    for column,label in [(1,"Холодный"),(3,"Повторный")]:
        samples=[r[column] for r in timings if r[column] is not None]
        if samples:
            lines.append(f"{label} старт. Успешно {len(samples)}/5, медиана {statistics.median(samples):g} мс.")
    return "\n".join(lines)+"\n"


if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("evidence",type=Path)
    parser.add_argument("markdown",type=Path)
    args=parser.parse_args()
    args.markdown.write_text(render(args.evidence),encoding="utf-8")
