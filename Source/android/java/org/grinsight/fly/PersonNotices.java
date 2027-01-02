package org.grinsight.fly;

import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

/** What a person sent, told of once and without a name, a sum or a word of it.
 * What waits for an answer is told of by the wallet again at every round. */
final class PersonNotices {
    enum What { MESSAGE, DECISION }

    private static final int SEEN = 256;
    private final Set<String> seen = Collections.newSetFromMap(new LinkedHashMap<String, Boolean>() {
        @Override protected boolean removeEldestEntry(Map.Entry<String, Boolean> eldest) { return size() > SEEN; }
    });

    synchronized What heard(String kind, String id) {
        What what;
        if ("message".equals(kind)) what = What.MESSAGE;
        else if ("needs_approval".equals(kind) || "reply_held".equals(kind) || "waits_for_password".equals(kind)) what = What.DECISION;
        else return null;
        return id == null || id.isEmpty() || seen.add(id) ? what : null;
    }

    static String channel(String code) {
        switch (code) {
            case "ru": return "Сообщения";
            case "de": return "Nachrichten";
            case "fr": return "Messages";
            case "ja": return "メッセージ";
            case "ko": return "메시지";
            case "zh": return "消息";
            case "tr": return "Mesajlar";
            case "es": return "Mensajes";
            default: return "Messages";
        }
    }

    static String text(String code, What what) {
        boolean message = what == What.MESSAGE;
        switch (code) {
            case "ru": return message ? "В кошельке новое сообщение" : "В кошельке что-то ждёт вас";
            case "de": return message ? "Neue Nachricht in der Wallet" : "In der Wallet wartet etwas auf dich";
            case "fr": return message ? "Nouveau message dans le portefeuille" : "Quelque chose vous attend dans le portefeuille";
            case "ja": return message ? "ウォレットに新しいメッセージがあります" : "ウォレットであなたの対応を待っているものがあります";
            case "ko": return message ? "지갑에 새 메시지가 있습니다" : "지갑에서 확인을 기다리는 일이 있습니다";
            case "zh": return message ? "钱包中有新消息" : "钱包中有事项等待您处理";
            case "tr": return message ? "Cüzdanda yeni bir mesaj var" : "Cüzdanda sizi bekleyen bir şey var";
            case "es": return message ? "Nuevo mensaje en el monedero" : "Algo le espera en el monedero";
            default: return message ? "New message in the wallet" : "Something in the wallet waits for you";
        }
    }
}
