package org.grinsight.fly;

import java.util.Locale;

final class PaymentNoticeText {
    private final String channel;
    private final String sent;
    private final String signature;

    private PaymentNoticeText(String channel, String sent, String signature) {
        this.channel = channel;
        this.sent = sent;
        this.signature = signature;
    }

    private static PaymentNoticeText language(String code) {
        switch (code) {
            case "ru": return new PaymentNoticeText("Платежи",
                    "Платёж %1$s на %2$s GRIN отправлен в сеть", "%s ответил(а) — нужна ваша подпись");
            case "de": return new PaymentNoticeText("Zahlungen",
                    "Zahlung an %1$s über %2$s GRIN ins Netzwerk gesendet", "%s hat geantwortet. Ihre Unterschrift ist nötig.");
            case "fr": return new PaymentNoticeText("Paiements",
                    "Paiement de %2$s GRIN à %1$s envoyé au réseau", "%s a répondu. Votre signature est requise.");
            case "ja": return new PaymentNoticeText("支払い",
                    "%1$s への %2$s GRIN の支払いをネットワークに送信しました", "%s から返信が届きました。署名してください。");
            case "ko": return new PaymentNoticeText("결제",
                    "%1$s 님에게 보내는 %2$s GRIN 결제를 네트워크에 전송했습니다", "%s 님이 응답했습니다. 서명이 필요합니다.");
            case "zh": return new PaymentNoticeText("付款",
                    "给 %1$s 的 %2$s GRIN 付款已发送到网络", "%s 已回复，需要您签名");
            default: return new PaymentNoticeText("Payments",
                    "Payment to %1$s of %2$s GRIN sent to the network", "%s replied — your signature is needed");
        }
    }

    static String channel(String code) { return language(code).channel; }

    // 0.5.0: replies about listings of the board
    static String boardChannel(String code) {
        switch (code) {
            case "ru": return "Доска объявлений";
            case "de": return "Kleinanzeigen";
            case "fr": return "Petites annonces";
            case "ja": return "掲示板";
            case "ko": return "게시판";
            case "zh": return "公告板";
            default: return "Board";
        }
    }

    static String boardReply(String code) {
        switch (code) {
            case "ru": return "Новое сообщение по объявлению";
            case "de": return "Neue Nachricht zu einer Anzeige";
            case "fr": return "Nouveau message à propos d’une annonce";
            case "ja": return "掲示に新しいメッセージがあります";
            case "ko": return "게시물에 새 메시지가 있습니다";
            case "zh": return "公告有新消息";
            default: return "New message about a listing";
        }
    }

    static String text(String code, PaymentNotices.Notice notice) {
        PaymentNoticeText copy = language(code);
        return String.format(Locale.ROOT, notice.sent ? copy.sent : copy.signature, notice.payment.name, notice.payment.amount);
    }
}
