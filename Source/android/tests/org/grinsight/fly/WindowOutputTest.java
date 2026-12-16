package org.grinsight.fly;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** Checks unrelated window output and queued frame selection without an Android socket. */
public final class WindowOutputTest {
    public static void main(String[] args) throws Exception {
        ByteArrayOutputStream fresh = new ByteArrayOutputStream();
        ScheduledThreadPoolExecutor timer = new ScheduledThreadPoolExecutor(1);
        java.util.concurrent.atomic.AtomicBoolean aborted = new java.util.concurrent.atomic.AtomicBoolean();
        WindowOutput previous = new WindowOutput(new ByteArrayOutputStream(), timer, () -> aborted.set(true), 5000);
        WindowOutput current = new WindowOutput(fresh, timer, () -> aborted.set(true), 5000);
        CountDownLatch writing = new CountDownLatch(1);
        CountDownLatch finish = new CountDownLatch(1);
        ExecutorService pool = Executors.newFixedThreadPool(2);
        try {
            Future<?> old = pool.submit(() -> {
                previous.write(out -> {
                    writing.countDown();
                    try {
                        if (!finish.await(5, TimeUnit.SECONDS)) throw new IOException("test write did not finish");
                    } catch (InterruptedException interrupted) {
                        Thread.currentThread().interrupt();
                        throw new IOException(interrupted);
                    }
                    out.write('1');
                }, () -> true);
                return null;
            });
            if (!writing.await(5, TimeUnit.SECONDS)) throw new AssertionError("first frame did not start");
            Future<?> next = pool.submit(() -> {
                current.write(out -> out.write('2'), () -> true);
                current.write(out -> out.write('3'), () -> false);
                return null;
            });
            next.get(5, TimeUnit.SECONDS);
            if (!"2\n".equals(new String(fresh.toByteArray(), StandardCharsets.UTF_8))) {
                throw new AssertionError("expected only the current complete frame");
            }
            finish.countDown();
            old.get(5, TimeUnit.SECONDS);
            CountDownLatch interrupted = new CountDownLatch(1);
            WindowOutput stalled = new WindowOutput(new ByteArrayOutputStream(), timer, interrupted::countDown, 50);
            stalled.write(out -> {
                try {
                    if (!interrupted.await(2, TimeUnit.SECONDS)) throw new AssertionError("write not interrupted");
                } catch (InterruptedException e) {
                    throw new IOException(e);
                }
            }, () -> true);
            assert !aborted.get();
        } finally {
            finish.countDown();
            pool.shutdownNow();
            timer.shutdownNow();
        }
        System.out.println("independent window outputs and stale frame selection: passed");
    }
}
