package org.grinsight.fly;

import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.UUID;

/** Tracks only contact payments initiated in this wallet session. No profile writes. */
final class PaymentNotices {
    static final String RECEIPT_PREFIX = "core-payment-notice-";
    private static final long REPLY_MILLIS = 15_000;
    private static final int MAX_PAYMENTS = 64;

    static final class Payment {
        final String op;
        final String notificationTag = "contact-" + UUID.randomUUID();
        final String name;
        final String amount;
        private boolean requestedSignature;

        Payment(String op, String name, String amount) {
            this.op = op;
            this.name = name;
            this.amount = amount;
        }
    }

    static final class Query {
        final String id = RECEIPT_PREFIX + UUID.randomUUID();
        final Payment payment;
        final long started;

        Query(Payment payment, long started) {
            this.payment = payment;
            this.started = started;
        }
    }

    static final class Notice {
        final Payment payment;
        final boolean sent;

        Notice(Payment payment, boolean sent) {
            this.payment = payment;
            this.sent = sent;
        }
    }

    private final LinkedHashMap<String, Payment> payments = new LinkedHashMap<>();
    private final LinkedHashSet<String> sent = new LinkedHashSet<>();
    private Query inFlight;

    boolean track(String op, String name, String amount) {
        if (!op.matches("[0-9a-f]{32}") || name.isEmpty() || name.codePointCount(0, name.length()) > 33
                || name.codePoints().anyMatch(Character::isISOControl) || !amount.matches("[0-9]{1,11}\\.[0-9]{2,9}")) {
            return false;
        }
        if (payments.containsKey(op) || sent.contains(op)) return true;
        if (payments.size() >= MAX_PAYMENTS) return false;
        payments.put(op, new Payment(op, name, amount));
        return true;
    }

    boolean waiting() { return !payments.isEmpty(); }

    Query next(long now) {
        if (inFlight != null && now - inFlight.started < REPLY_MILLIS) return null;
        Iterator<Payment> order = payments.values().iterator();
        if (!order.hasNext()) return null;
        Payment payment = order.next();
        order.remove();
        payments.put(payment.op, payment);
        inFlight = new Query(payment, now);
        return inFlight;
    }

    Notice accepted(String op) {
        Payment payment = payments.remove(op);
        if (payment == null) return null;
        if (sent.size() >= MAX_PAYMENTS) {
            Iterator<String> oldest = sent.iterator();
            oldest.next();
            oldest.remove();
        }
        sent.add(op);
        return new Notice(payment, true);
    }

    Notice observed(String id, long now, boolean sent, boolean terminal, boolean manual) {
        if (inFlight == null || !inFlight.id.equals(id)) return null;
        Query query = inFlight;
        inFlight = null;
        if (now - query.started >= REPLY_MILLIS || payments.get(query.payment.op) != query.payment) return null;
        if (sent) return accepted(query.payment.op);
        if (terminal) {
            payments.remove(query.payment.op);
        } else if (manual && !query.payment.requestedSignature) {
            query.payment.requestedSignature = true;
            return new Notice(query.payment, false);
        }
        return null;
    }

    void stop() {
        inFlight = null;
        payments.clear();
        sent.clear();
    }
}
