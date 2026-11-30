package org.grinsight.fly;

/** A synthetic open session, with and without a window attached. */
public final class PaymentNoticesTest {
    public static void main(String[] args) {
        PaymentNotices payments = new PaymentNotices();
        String first = "11".repeat(16);
        String second = "22".repeat(16);
        assert !payments.track("not an operation", "Alice", "1.00");
        assert !payments.track(first, "Alice\n", "1.00");
        assert !payments.track(first, "Alice", "1 000.00");
        assert payments.track(first, "Alice", "1.023000001");
        assert payments.track(second, "Bob", "2.00");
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
        assert PaymentNoticeText.text("en", manual).equals("Bob replied — your signature is needed");

        PaymentNotices.Query next = payments.next(7);
        PaymentNotices.Notice sent = payments.accepted(first);
        assert sent != null && sent.sent;
        assert PaymentNoticeText.text("ru", sent).equals("Платёж Alice на 1.023000001 GRIN отправлен в сеть");
        assert PaymentNoticeText.text("zh", sent).contains("1.023000001 GRIN");
        assert payments.observed(next.id, 8, true, false, false) == null;
        assert payments.track(first, "Alice", "1.023000001");
        assert payments.accepted(first) == null;

        PaymentNotices.Query retry = payments.next(9);
        assert payments.observed(retry.id, 10, false, false, true) == null;
        PaymentNotices.Query cancelled = payments.next(11);
        assert payments.observed(cancelled.id, 12, false, true, true) == null;
        assert !payments.waiting();

        assert payments.track(second, "Bob", "2.00");
        PaymentNotices.Query stale = payments.next(13);
        assert payments.observed(stale.id, 20_000, true, false, false) == null;
        PaymentNotices.Query beforeStop = payments.next(20_001);
        payments.stop();
        assert !payments.waiting();
        assert payments.accepted(second) == null;
        assert payments.observed(beforeStop.id, 20_002, true, false, false) == null;
    }
}
