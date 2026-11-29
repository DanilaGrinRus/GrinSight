package org.grinsight.fly;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;

/** The bytes copied into the system session must still match the verified file. */
final class InstallPayload {
    static final long MAX_BYTES = 300L * 1024 * 1024;

    static void copy(InputStream input, OutputStream output, long size, String expected) throws IOException {
        if (size <= 0 || size > MAX_BYTES || !expected.matches("[a-f0-9]{64}")) {
            throw new IOException("invalid APK metadata");
        }
        MessageDigest sha256;
        try {
            sha256 = MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException unavailable) {
            throw new IOException("SHA-256 is unavailable", unavailable);
        }
        byte[] buffer = new byte[65536];
        long copied = 0;
        int count;
        while ((count = input.read(buffer)) != -1) {
            copied += count;
            if (copied > size) throw new IOException("APK size changed");
            sha256.update(buffer, 0, count);
            output.write(buffer, 0, count);
        }
        byte[] required = new byte[32];
        for (int i = 0; i < required.length; i++) {
            required[i] = (byte) Integer.parseInt(expected.substring(2 * i, 2 * i + 2), 16);
        }
        if (copied != size || !MessageDigest.isEqual(required, sha256.digest())) {
            throw new IOException("APK no longer matches the signed digest");
        }
    }

    private InstallPayload() {}
}
