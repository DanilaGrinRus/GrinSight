package org.grinsight.fly;

/** A synthetic open session, with and without a window attached. */
public final class PaymentNoticesTest {
    public static void main(String[] args) {
        java.util.List<String> muted = java.util.Arrays.asList("lang=ru", " notices=off ");
        assert PaymentNoticeText.preference(muted, true) == null;
        assert "ru".equals(PaymentNoticeText.preference(muted, false));
        assert "en".equals(PaymentNoticeText.preference(java.util.Collections.emptyList(), true));
        PaymentNotices payments = new PaymentNotices();
        String first = "11".repeat(16);
        String second = "22".repeat(16);
        assert !payments.track("not an operation");
        assert !payments.track(first + "\n");
        assert !payments.track(first.substring(1));
        assert payments.track(first);
        assert payments.track(second);
        assert payments.accepted("33".repeat(16)) == null;

        PaymentNotices.Query one = payments.next(1);
        assert one.payment.op.equals(first);
        assert payments.next(2) == null;
        assert payments.observed("other", 3, true, false, false) == null;
        // A reply waiting for a verified tip or a signed transaction still waiting
        // for a network receipt has no notification.
        assert payments.observed(one.id, 4, false, false, false) == null;
        PaymentNotices.Query two = payments.next(5);
        assert two.payment.op.equals(second);
        PaymentNotices.Notice manual = payments.observed(two.id, 6, false, false, true);
        assert manual != null && !manual.sent && manual.payment.op.equals(second);
        assert PaymentNoticeText.text("en", manual).equals("Reply received — your signature is needed");

        PaymentNotices.Query next = payments.next(7);
        PaymentNotices.Notice sent = payments.accepted(first);
        assert sent != null && sent.sent;
        assert PaymentNoticeText.text("ru", sent).equals("Платёж отправлен в сеть");
        for (String lang : new String[]{"ru","de","en","fr","ja","ko","zh","tr","es"}) {
            String text = PaymentNoticeText.text(lang, sent) + PaymentNoticeText.text(lang, manual);
            assert !text.contains("Bob") && !text.contains("Alice") && !text.contains("GRIN");
            assert !text.contains("1.023000001") && !text.contains("2.00") && !text.contains(first);
        }
        assert payments.observed(next.id, 8, true, false, false) == null;
        assert payments.track(first);
        assert payments.accepted(first) == null;

        PaymentNotices.Query retry = payments.next(9);
        assert payments.observed(retry.id, 10, false, false, true) == null;
        PaymentNotices.Query cancelled = payments.next(11);
        assert payments.observed(cancelled.id, 12, false, true, true) == null;
        assert !payments.waiting();

        assert payments.track(second);
        PaymentNotices.Query stale = payments.next(13);
        assert payments.observed(stale.id, 20_000, true, false, false) == null;
        PaymentNotices.Query beforeStop = payments.next(20_001);
        payments.stop();
        assert !payments.waiting();
        assert payments.accepted(second) == null;
        assert payments.observed(beforeStop.id, 20_002, true, false, false) == null;
    }
}
