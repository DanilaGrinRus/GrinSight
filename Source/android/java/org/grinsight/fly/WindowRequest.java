package org.grinsight.fly;

import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** Identifies service requests in the canonical UI frame without decoding wallet secrets. */
final class WindowRequest extends ByteArrayOutputStream {
    private static final byte[] START = ascii("{\"id\":");
    private static final byte[] VERSION_FIRST = ascii("{\"jsonrpc\":\"2.0\",\"id\":");
    private static final byte[] VERSION_AFTER_ID = ascii(",\"jsonrpc\":\"2.0\"");
    private static final byte[] RESTART = ascii(",\"method\":\"service.restart\",\"params\":{}}");
    private static final byte[] TRACK = ascii(",\"method\":\"service.track_payment\",\"params\":");

    enum Control { RESTART, TRACK, NONE }

    /** Room for any line with a password: growing would leave copies behind. */
    WindowRequest() { super(64 * 1024); }

    Control control() {
        boolean versionFirst = has(0, VERSION_FIRST);
        if (!versionFirst && !has(0, START)) return Control.NONE;
        int id = versionFirst ? VERSION_FIRST.length : START.length;
        int cursor = id;
        while (cursor < count && buf[cursor] >= '0' && buf[cursor] <= '9') cursor++;
        if (cursor == id || (buf[id] == '0' && cursor != id + 1) || cursor - id > 20) return Control.NONE;
        if (cursor - id == 20) {
            try { Long.parseUnsignedLong(new String(buf, id, 20, StandardCharsets.US_ASCII)); }
            catch (NumberFormatException outsideRequestRange) { return Control.NONE; }
        }
        if (!versionFirst) {
            if (!has(cursor, VERSION_AFTER_ID)) return Control.NONE;
            cursor += VERSION_AFTER_ID.length;
        }
        if (count - cursor == RESTART.length && has(cursor, RESTART)) return Control.RESTART;
        if (has(cursor, TRACK)) return Control.TRACK;
        return Control.NONE;
    }

    @Override public synchronized void reset() {
        Arrays.fill(buf, 0, count, (byte) 0);
        super.reset();
    }

    private boolean has(int offset, byte[] prefix) {
        if (count - offset < prefix.length) return false;
        for (int i = 0; i < prefix.length; i++) {
            if (buf[offset + i] != prefix[i]) return false;
        }
        return true;
    }

    private static byte[] ascii(String text) {
        return text.getBytes(StandardCharsets.US_ASCII);
    }
}
