package org.grinsight.fly;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** One bounded host line. Ordinary RPC results are forwarded as bytes. */
final class HostFrame extends ByteArrayOutputStream {
    // Both the paycore runner and the board use this serialized event envelope.
    private static final byte[] EVENT = "{\"jsonrpc\":\"2.0\",\"method\":\"paycore.event\",\"params\":"
            .getBytes(StandardCharsets.US_ASCII);

    private final int limit;

    HostFrame(int capacity) { this(capacity, capacity); }

    /** Room for {@code capacity} bytes, growing up to {@code limit} for a rare long answer. */
    HostFrame(int capacity, int limit) {
        super(capacity);
        this.limit = Math.max(capacity, limit);
    }

    /** Grows here, so that the smaller buffer is wiped before it is let go. */
    @Override public synchronized void write(int b) {
        if (count == buf.length && count < limit) {
            byte[] old = buf;
            buf = Arrays.copyOf(old, (int) Math.min(2L * Math.max(old.length, 32), limit));
            Arrays.fill(old, (byte) 0);
        }
        super.write(b);
    }

    /** Consume one newline-terminated RPC, including its delimiter. */
    static int readLine(InputStream in, ByteArrayOutputStream into, int limit) throws IOException {
        into.reset();
        int length = 0;
        while (true) {
            int b = in.read();
            if (b == -1) { into.reset(); return -1; }
            if (b == '\n') return length;
            if (length < limit) {
                into.write(b);
                length++;
            } else if (length == limit) {
                into.reset();
                length++;   // Discard the remainder through its newline.
            }
        }
    }

    InputStream readBuffer() { return new ByteArrayInputStream(buf, 0, count); }

    boolean isWalletEvent() {
        if (count < EVENT.length) return false;
        for (int i = 0; i < EVENT.length; i++) {
            if (buf[i] != EVENT[i]) return false;
        }
        return true;
    }

    @Override public synchronized void reset() {
        Arrays.fill(buf, 0, count, (byte) 0);
        super.reset();
    }

    @Override public void close() { reset(); }
}
