package org.grinsight.fly;

import java.io.IOException;
import java.util.Arrays;

/** One snapshot, one terminal result. Never propagate provider messages to the UI. */
final class ExportWriter {
    private ExportWriter() {}

    interface Operation { String write() throws IOException; }

    static String complete(byte[] snapshot, Operation operation) {
        try {
            return operation.write();
        } catch (IOException | RuntimeException unavailable) {
            return "failed";
        } finally {
            Arrays.fill(snapshot, (byte) 0);
        }
    }
}
