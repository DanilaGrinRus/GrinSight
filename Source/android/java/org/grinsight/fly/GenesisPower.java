package org.grinsight.fly;

import java.util.Objects;
import java.util.UUID;

/** Access under this controller's own lock. Time is Android's elapsed realtime. */
final class GenesisPower {
    static final String RECEIPT_PREFIX = "core-genesis-power-";
    static final long POLL_MILLIS = 15_000;
    static final long WAKE_MILLIS = 45_000;
    private static final long REPLY_MILLIS = 30_000;

    static final class Progress {
        final String stage;
        final boolean active;
        final long verified;
        final long target;

        Progress(String stage, boolean active, long verified, long target) {
            this.stage = stage;
            this.active = active;
            this.verified = verified;
            this.target = target;
        }

        boolean sameAs(Progress other) {
            return other != null && stage.equals(other.stage) && active == other.active
                    && verified == other.verified && target == other.target;
        }
    }

    interface Sink {
        void hold(long timeoutMillis);
        void release();
        void notice(Progress progress);
    }

    private final Sink sink;
    private String pending;
    private long requestedAt;
    private Progress last;

    GenesisPower(Sink sink) { this.sink = sink; }

    String request(long now) {
        if (pending != null) {
            if (now - requestedAt < REPLY_MILLIS) return null;
            stop();
        }
        pending = RECEIPT_PREFIX + UUID.randomUUID();
        requestedAt = now;
        return pending;
    }

    boolean accepts(String id, long now) {
        if (pending == null || !Objects.equals(id, pending)) return false;
        pending = null;
        if (now - requestedAt < REPLY_MILLIS) return true;
        stop();
        return false;
    }

    void observed(Progress progress) {
        if (progress != null && progress.active) sink.hold(WAKE_MILLIS);
        else sink.release();
        if (!(progress == null ? last == null : progress.sameAs(last))) sink.notice(progress);
        last = progress;
    }

    void stop() {
        pending = null;
        observed(null);
    }
}
