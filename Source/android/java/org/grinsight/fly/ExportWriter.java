package org.grinsight.fly;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Arrays;

/** One snapshot, one terminal result. Never propagate provider messages to the UI. */
final class ExportWriter {
    private ExportWriter() {}

    interface Operation { String write() throws IOException; }

    // The wallet has already authenticated the profile and sealed the private
    // file. Check the framing before handing its bytes to a document provider.
    static void copyTransfer(InputStream input, OutputStream output, long size) throws IOException {
        if (size <= 78 || size > (64L << 20) + 78) throw new IOException("invalid transfer size");
        byte[] block = new byte[64 * 1024];
        try {
            java.io.DataInputStream source = new java.io.DataInputStream(input);
            source.readFully(block, 0, 62);
            long body = java.nio.ByteBuffer.wrap(block).order(java.nio.ByteOrder.LITTLE_ENDIAN).getInt(58);
            if (!"GrinSight-Move-1".equals(new String(block, 0, 16, java.nio.charset.StandardCharsets.US_ASCII))
                    || block[16] != 1 || (block[17] != 1 && block[17] != 2 && block[17] != 3)
                    || body != size - 78) throw new IOException("invalid transfer header");
            output.write(block, 0, 62);
            long left = size - 62;
            while (left > 0) {
                int n = (int) Math.min(block.length, left);
                source.readFully(block, 0, n);
                output.write(block, 0, n);
                left -= n;
            }
            if (source.read() != -1) throw new IOException("changed transfer size");
        } finally {
            Arrays.fill(block, (byte) 0);
        }
    }

    // A document the owner chose, on its way into the app's private files.
    // Only the framing is checked here; the wallet opens the seal.
    static void importTransfer(InputStream input, OutputStream output) throws IOException {
        byte[] block = new byte[64 * 1024];
        try {
            java.io.DataInputStream source = new java.io.DataInputStream(input);
            source.readFully(block, 0, 62);
            long body = java.nio.ByteBuffer.wrap(block).order(java.nio.ByteOrder.LITTLE_ENDIAN).getInt(58);
            if (!"GrinSight-Move-1".equals(new String(block, 0, 16, java.nio.charset.StandardCharsets.US_ASCII))
                    || body < 1 || body > (64L << 20)) throw new IOException("invalid transfer header");
            output.write(block, 0, 62);
            long left = body + 16;
            while (left > 0) {
                int n = (int) Math.min(block.length, left);
                source.readFully(block, 0, n);
                output.write(block, 0, n);
                left -= n;
            }
            if (source.read() != -1) throw new IOException("bytes after the transfer file");
        } finally {
            Arrays.fill(block, (byte) 0);
        }
    }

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
