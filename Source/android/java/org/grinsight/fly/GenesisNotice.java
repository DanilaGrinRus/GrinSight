package org.grinsight.fly;

/** Notification copy follows the same language selection as the window. */
final class GenesisNotice {
    private final String idle;
    private final String checking;
    private final String converting;
    private final String paused;
    private final String header;

    private GenesisNotice(String idle, String checking, String converting, String paused, String header) {
        this.idle = idle;
        this.checking = checking;
        this.converting = converting;
        this.paused = paused;
        this.header = header;
    }

    private static GenesisNotice language(String code) {
        switch (code) {
            case "ru": return new GenesisNotice("Кошелёк работает · открыть для блокировки",
                    "Проверка от genesis", "Преобразование сохранённой истории", "пауза", "Заголовок");
            case "de": return new GenesisNotice("Wallet läuft · zum Sperren öffnen",
                    "Prüfung ab Genesis", "Gespeicherten Verlauf umwandeln", "pausiert", "Blockheader");
            case "fr": return new GenesisNotice("Portefeuille actif · ouvrir pour verrouiller",
                    "Vérification depuis genesis", "Conversion de l’historique enregistré", "en pause", "En-tête");
            case "zh": return new GenesisNotice("钱包正在运行 · 打开后可锁定",
                    "从创世区块开始验证", "正在转换已保存的历史", "暂停", "区块头");
            case "ko": return new GenesisNotice("지갑 실행 중 · 열어서 잠그기",
                    "제네시스부터 검증", "저장된 기록 변환", "일시 중지", "블록 헤더");
            case "ja": return new GenesisNotice("ウォレット稼働中 · 開いてロック",
                    "ジェネシスから検証", "保存済み履歴を変換", "一時停止", "ブロックヘッダー");
            case "tr": return new GenesisNotice("Cüzdan çalışıyor · kilitlemek için açın",
                    "Genesis’ten beri denetleniyor", "Kayıtlı geçmiş dönüştürülüyor", "duraklatıldı", "Blok başlığı");
            case "es": return new GenesisNotice("Monedero en marcha · ábrelo para bloquearlo",
                    "Comprobando desde genesis", "Convirtiendo el historial guardado", "en pausa", "Cabecera");
            default: return new GenesisNotice("Wallet process running · open to lock",
                    "Checking from genesis", "Converting saved history", "paused", "Header");
        }
    }

    /** The wallet's process ended by itself while its window was closed. */
    static String stopped(String code) {
        switch (code) {
            case "ru": return "Кошелёк остановился · откройте его снова";
            case "de": return "Wallet angehalten · bitte wieder öffnen";
            case "fr": return "Portefeuille arrêté · rouvrez-le";
            case "zh": return "钱包已停止 · 请重新打开";
            case "ko": return "지갑이 중지됨 · 다시 여세요";
            case "ja": return "ウォレットが停止 · もう一度開いてください";
            case "tr": return "Cüzdan durdu · yeniden açın";
            case "es": return "Monedero detenido · ábrelo de nuevo";
            default: return "Wallet stopped · open it again";
        }
    }

    /** The process runs, but the wallet is locked: it receives nothing. */
    static String locked(String code) {
        switch (code) {
            case "ru": return "Кошелёк заперт · откройте, чтобы получать";
            case "de": return "Wallet gesperrt · zum Empfangen öffnen";
            case "fr": return "Portefeuille verrouillé · ouvrez-le pour recevoir";
            case "zh": return "钱包已锁定 · 打开后才能收款";
            case "ko": return "지갑 잠김 · 받으려면 여세요";
            case "ja": return "ウォレットはロック中 · 受け取るには開いてください";
            case "tr": return "Cüzdan kilitli · almak için açın";
            case "es": return "Monedero bloqueado · ábrelo para recibir";
            default: return "Wallet locked · open it to receive";
        }
    }

    static boolean hasTarget(GenesisPower.Progress progress) {
        return progress.target > 0 && progress.target >= progress.verified;
    }

    static String text(String code, GenesisPower.Progress progress) {
        GenesisNotice copy = language(code);
        if (progress == null) return copy.idle;
        String stage = progress.stage.equals("migrating") ? copy.converting : copy.checking;
        String pause = progress.active ? "" : " (" + copy.paused + ")";
        String total = hasTarget(progress) ? " / ~" + progress.target : "";
        return stage + pause + " · " + copy.header + " " + progress.verified + total;
    }
}
