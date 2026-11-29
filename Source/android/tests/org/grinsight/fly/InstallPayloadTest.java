package org.grinsight.fly;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

public final class InstallPayloadTest {
    private static final byte[] PAYLOAD = "abc".getBytes(StandardCharsets.US_ASCII);
    private static final String HASH = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    private static void fails(byte[] bytes, long size, String hash) throws IOException {
        try {
            InstallPayload.copy(new ByteArrayInputStream(bytes), new ByteArrayOutputStream(), size, hash);
        } catch (IOException expected) {
            return;
        }
        throw new AssertionError("changed APK entered PackageInstaller");
    }

    public static void main(String[] args) throws IOException {
        ByteArrayOutputStream copied = new ByteArrayOutputStream();
        InstallPayload.copy(new ByteArrayInputStream(PAYLOAD), copied, PAYLOAD.length, HASH);
        if (!Arrays.equals(PAYLOAD, copied.toByteArray())) throw new AssertionError("changed during the copy");
        fails(PAYLOAD, PAYLOAD.length, "00".repeat(32));
        fails(PAYLOAD, 2, HASH);
        fails(PAYLOAD, 4, HASH);
        fails(PAYLOAD, InstallPayload.MAX_BYTES + 1, HASH);
        System.out.println("APK payload digest and size are checked during the copy");
    }
}
