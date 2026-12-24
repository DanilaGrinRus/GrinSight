package org.grinsight.fly;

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
                    "Платёж отправлен в сеть", "Получен ответ. Нужна ваша подпись");
            case "de": return new PaymentNoticeText("Zahlungen",
                    "Zahlung ans Netzwerk gesendet", "Antwort erhalten. Ihre Unterschrift ist nötig.");
            case "fr": return new PaymentNoticeText("Paiements",
                    "Paiement envoyé au réseau", "Réponse reçue. Votre signature est requise.");
            case "ja": return new PaymentNoticeText("支払い",
                    "支払いをネットワークに送信しました", "返信が届きました。署名してください。");
            case "ko": return new PaymentNoticeText("결제",
                    "결제를 네트워크에 전송했습니다", "응답이 도착했습니다. 서명이 필요합니다.");
            case "zh": return new PaymentNoticeText("付款",
                    "付款已发送到网络", "已收到回复，需要您签名");
            case "tr": return new PaymentNoticeText("Ödemeler",
                    "Ödeme ağa gönderildi", "Yanıt geldi. İmzanız gerekiyor");
            case "es": return new PaymentNoticeText("Pagos",
                    "Pago enviado a la red", "Respuesta recibida. Falta tu firma");
            default: return new PaymentNoticeText("Payments",
                    "Payment sent to the network", "Reply received — your signature is needed");
        }
    }

    static String channel(String code) { return language(code).channel; }

    /** The foreground service notification is mandatory. Payment and board
     * notices honour the current preference, including after a later mute. */
    static String preference(Iterable<String> lines, boolean optional) {
        String language = "en";
        for (String line : lines) {
            String word = line.trim();
            if (optional && word.equals("notices=off")) return null;
            if (word.startsWith("lang=")) language = word.substring("lang=".length());
        }
        return language;
    }

    // 0.5.0: replies about listings of the board
    static String boardChannel(String code) {
        switch (code) {
            case "ru": return "Доска объявлений";
            case "de": return "Kleinanzeigen";
            case "fr": return "Petites annonces";
            case "ja": return "掲示板";
            case "ko": return "게시판";
            case "zh": return "公告板";
            case "tr": return "İlan panosu";
            case "es": return "Tablón de anuncios";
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
            case "tr": return "Bir ilan hakkında yeni mesaj";
            case "es": return "Nuevo mensaje sobre un anuncio";
            default: return "New message about a listing";
        }
    }

    static String text(String code, PaymentNotices.Notice notice) {
        PaymentNoticeText copy = language(code);
        return notice.sent ? copy.sent : copy.signature;
    }
}
