package org.grinsight.fly;

import java.io.IOException;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

public final class ExportWriterTest {
    public static void main(String[] args) throws Exception {
        transfer();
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

    private static void transfer() throws IOException {
        byte[] file = new byte[150_000];
        java.nio.ByteBuffer.wrap(file).order(java.nio.ByteOrder.LITTLE_ENDIAN)
                .put("GrinSight-Move-1".getBytes(java.nio.charset.StandardCharsets.US_ASCII))
                .put((byte) 1).put((byte) 2).putInt(58, file.length - 78);
        file[file.length - 1] = 42;
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        ExportWriter.copyTransfer(new ByteArrayInputStream(file), out, file.length);
        assert Arrays.equals(file, out.toByteArray());
        for (int length : new int[]{file.length - 1, file.length + 1}) {
            try {
                ExportWriter.copyTransfer(new ByteArrayInputStream(Arrays.copyOf(file, length)), out, file.length);
                throw new AssertionError("changed file");
            } catch (IOException expected) {}
        }
        assert "failed".equals(ExportWriter.complete(new byte[0], () -> {
            ExportWriter.copyTransfer(new ByteArrayInputStream(file), new java.io.OutputStream() {
                public void write(int b) throws IOException { throw new IOException(); }
            }, file.length);
            return "saved";
        }));
        out.reset();
        ExportWriter.importTransfer(new ByteArrayInputStream(file), out);
        assert Arrays.equals(file, out.toByteArray());
        byte[] other = file.clone();
        other[0] = 'g';
        byte[] huge = file.clone();
        java.nio.ByteBuffer.wrap(huge).order(java.nio.ByteOrder.LITTLE_ENDIAN).putInt(58, (64 << 20) + 1);
        for (byte[] bad : new byte[][]{Arrays.copyOf(file, 61), Arrays.copyOf(file, file.length - 1),
                Arrays.copyOf(file, file.length + 1), other, huge}) {
            try {
                ExportWriter.importTransfer(new ByteArrayInputStream(bad), new ByteArrayOutputStream());
                throw new AssertionError("not a transfer file");
            } catch (IOException expected) {}
        }
        file[16] = 2;
        out.reset();
        try {
            ExportWriter.copyTransfer(new ByteArrayInputStream(file), out, file.length);
            throw new AssertionError("unknown version");
        } catch (IOException expected) { assert out.size() == 0; }
    }
}
