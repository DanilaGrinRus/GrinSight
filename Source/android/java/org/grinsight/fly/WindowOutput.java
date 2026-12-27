package org.grinsight.fly;

import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.Arrays;
import java.util.function.BooleanSupplier;

/**
 * The lines on their way to one window, in order. Android freezes the
 * process of a minimised window: it reads nothing for hours and is still the
 * same window when the owner comes back. So a full socket is waited out by a
 * thread of its own. The wallet's output never waits for a window, and slow
 * reading does not end the connection. What waits is bounded: events are
 * dropped and counted first, and only answers past the last limit disconnect.
 */
final class WindowOutput {
    /** Events of the chain, which come with every step of a sync. */
    static final int CHAIN_LIMIT = 64 * 1024;
    /** Other events: a request, a reply, a listing. */
    static final int EVENT_LIMIT = 1024 * 1024;

    enum Kind { CHAIN_EVENT, EVENT, ANSWER }

    private static final class Entry {
        final byte[] line;
        final boolean answer;
        final BooleanSupplier stillCurrent;

        Entry(byte[] line, boolean answer, BooleanSupplier stillCurrent) {
            this.line = line;
            this.answer = answer;
            this.stillCurrent = stillCurrent;
        }
    }

    private final OutputStream target;
    private final Runnable disconnect;
    private final long answerLimit;
    private final ArrayDeque<Entry> waiting = new ArrayDeque<>();
    // Counted apart: a long conversation on its way must not cost the owner an event.
    private long answerBytes;
    private long eventBytes;
    private long dropped;
    private boolean closed;

    WindowOutput(OutputStream target, Runnable disconnect, long answerLimit) {
        this.target = target;
        this.disconnect = disconnect;
        this.answerLimit = answerLimit;
        Thread writer = new Thread(this::run, "core-window-out");
        writer.setDaemon(true);
        writer.start();
    }

    /** Takes the line over and wipes it once it is written or let go. Never waits for the window. */
    void write(byte[] line, Kind kind, BooleanSupplier stillCurrent) {
        boolean overflow = false;
        synchronized (this) {
            boolean answer = kind == Kind.ANSWER;
            long limit = answer ? answerLimit : kind == Kind.EVENT ? EVENT_LIMIT : CHAIN_LIMIT;
            if (!closed && (answer ? answerBytes : eventBytes) + line.length <= limit) {
                waiting.add(new Entry(line, answer, stillCurrent));
                if (answer) answerBytes += line.length;
                else eventBytes += line.length;
                notifyAll();
                return;
            }
            Arrays.fill(line, (byte) 0);
            if (closed) return;
            if (kind == Kind.ANSWER) overflow = true;
            else dropped++;
        }
        if (overflow) {
            close();
            disconnect.run();
        }
    }

    /** What still waits is wiped. A write in progress ends when the socket is closed. */
    synchronized void close() {
        closed = true;
        for (Entry entry : waiting) Arrays.fill(entry.line, (byte) 0);
        waiting.clear();
        answerBytes = 0;
        eventBytes = 0;
        notifyAll();
    }

    private void run() {
        try {
            while (true) {
                Entry entry;
                long missed;
                synchronized (this) {
                    while (waiting.isEmpty() && !closed) wait();
                    if (closed) return;
                    entry = waiting.remove();
                    missed = dropped;
                    dropped = 0;
                }
                try {
                    // The wallet process may have been replaced while the line waited.
                    if (entry.stillCurrent.getAsBoolean()) {
                        if (missed > 0) {
                            target.write(("{\"jsonrpc\":\"2.0\",\"method\":\"host.events_dropped\",\"params\":{\"count\":"
                                    + missed + "}}\n").getBytes(StandardCharsets.US_ASCII));
                        }
                        target.write(entry.line);
                        target.write('\n');
                        target.flush();
                    }
                } finally {
                    synchronized (this) {
                        Arrays.fill(entry.line, (byte) 0);
                        // close() has already counted everything out
                        if (!closed) {
                            if (entry.answer) answerBytes -= entry.line.length;
                            else eventBytes -= entry.line.length;
                        }
                    }
                }
            }
        } catch (IOException | InterruptedException ended) {
            close();
            disconnect.run();
        }
    }
}
