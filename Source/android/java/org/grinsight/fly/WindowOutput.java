package org.grinsight.fly;

import java.io.IOException;
import java.io.OutputStream;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.BooleanSupplier;

/** Serializes replies to one window without holding the service's selection lock. */
final class WindowOutput {
    interface Frame { void writeTo(OutputStream target) throws IOException; }

    private final OutputStream target;
    private final ScheduledExecutorService timer;
    private final Runnable interrupt;
    private final long timeoutMillis;

    WindowOutput(OutputStream target, ScheduledExecutorService timer, Runnable interrupt, long timeoutMillis) {
        this.target = target;
        this.timer = timer;
        this.interrupt = interrupt;
        this.timeoutMillis = timeoutMillis;
    }

    synchronized void write(Frame frame, BooleanSupplier stillCurrent) throws IOException {
        if (!stillCurrent.getAsBoolean()) return;
        // Do not queue copies of wallet frames. A stalled window is detached
        // by shutting down only its socket, independently of the writer lock.
        AtomicBoolean finished = new AtomicBoolean();
        ScheduledFuture<?> deadline;
        try {
            deadline = timer.schedule(() -> {
                if (finished.compareAndSet(false, true)) interrupt.run();
            }, timeoutMillis, TimeUnit.MILLISECONDS);
        } catch (RejectedExecutionException stopped) {
            throw new IOException("window timer stopped", stopped);
        }
        try {
            frame.writeTo(target);
            target.write('\n');
            target.flush();
        } finally {
            finished.set(true);
            deadline.cancel(false);
        }
    }
}
