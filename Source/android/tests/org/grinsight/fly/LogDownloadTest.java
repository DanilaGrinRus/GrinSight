package org.grinsight.fly;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.util.Arrays;

public final class LogDownloadTest implements LogDownload.Store<String> {
    private final int fault;
    private boolean closed, discarded, published;
    private final ByteArrayOutputStream data = new ByteArrayOutputStream();
    private LogDownloadTest(int fault) { this.fault = fault; }
    public String create() { return fault == 1 ? null : "pending"; }
    public OutputStream open(String name) {
        assert name.equals("pending");
        if (fault == 2) return null;
        return new OutputStream() {
            public void write(int b) throws IOException {
                if (fault == 3 && data.size() != 0) throw new IOException();
                data.write(b);
            }
            public void close() throws IOException {
                if (fault == 4) throw new IOException();
                closed = true;
            }
        };
    }
    public boolean publish(String name) {
        assert closed && name.equals("pending") && data.size() == 3;
        if (fault == 5) return false;
        if (fault == 6) throw new SecurityException();
        published = true;
        return true;
    }
    public void discard(String name) {
        assert name.equals("pending") && !discarded && !published;
        discarded = true;
    }
    public static void main(String[] args) {
        String log = "grinsight-network.txt";
        assert LogDownload.applies(29, log, "text/plain");
        assert !LogDownload.applies(28, log, "text/plain");
        assert !LogDownload.applies(36, "card.txt", "text/plain");
        assert !LogDownload.applies(36, log, "image/png");
        byte[] bytes = {1, 2, 3};
        for (int fault = 0; fault <= 6; fault++) {
            LogDownloadTest test = new LogDownloadTest(fault);
            assert LogDownload.save(test, bytes) == (fault == 0);
            assert test.published == (fault == 0);
            assert test.discarded == (fault > 1);
            if (fault == 0) assert Arrays.equals(bytes, test.data.toByteArray());
        }
    }
}
