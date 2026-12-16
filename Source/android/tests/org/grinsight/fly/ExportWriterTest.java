package org.grinsight.fly;

import java.io.IOException;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

public final class ExportWriterTest {
    public static void main(String[] args) throws Exception {
        byte[] bytes = {1, 2, 3};
        CountDownLatch started = new CountDownLatch(1);
        CountDownLatch closed = new CountDownLatch(1);
        FutureTask<String> write = new FutureTask<>(() -> ExportWriter.complete(bytes, () -> {
            started.countDown();
            try {
                if (!closed.await(5, TimeUnit.SECONDS)) throw new IOException();
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                throw new IOException(e);
            }
            return "saved";
        }));
        new Thread(write).start();
        try {
            assert started.await(5, TimeUnit.SECONDS);
            assert !write.isDone() && bytes[0] == 1;
        } finally {
            closed.countDown();
        }
        assert "saved".equals(write.get(5, TimeUnit.SECONDS));
        assert Arrays.equals(bytes, new byte[3]);
        bytes[0] = 1;
        assert "failed".equals(ExportWriter.complete(bytes, () -> { throw new IOException(); }));
        assert bytes[0] == 0;
        bytes[0] = 2;
        assert "failed".equals(ExportWriter.complete(bytes, () -> { throw new SecurityException(); }));
        assert bytes[0] == 0;
    }
}
