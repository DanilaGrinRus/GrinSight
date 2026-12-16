package org.grinsight.fly;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

public final class PhotoSourceTest {
    public static void main(String[] args) throws Exception {
        Path root = Files.createTempDirectory("photo-source-test");
        Path slot = Files.createDirectory(root.resolve("adimg-0123456789ABCDEF"));
        Path result = slot.resolve("image");
        Path unrelated = Files.createDirectory(root.resolve("adimg-unrelated"));
        try {
            assert PhotoSource.validDirectory(slot.getFileName().toString());
            assert !PhotoSource.validDirectory("../somewhere");
            assert !PhotoSource.validDirectory("adimg-0123456789ABCDEF/../");
            assert "failed".equals(PhotoSource.copy(null, slot));
            assert "failed".equals(PhotoSource.copy(new ByteArrayInputStream(new byte[0]), slot));
            Files.delete(result);
            byte[] bytes = new byte[] { 1, 2, 3, 4 };
            assert "photo".equals(PhotoSource.copy(new ByteArrayInputStream(bytes), slot));
            assert Arrays.equals(bytes, Files.readAllBytes(result));
            try {
                PhotoSource.copy(new ByteArrayInputStream(new byte[] { 5 }), slot);
                throw new AssertionError("reused picker slot");
            } catch (java.nio.file.FileAlreadyExistsException expected) { }
            Files.delete(result);
            try (InputStream tooLarge = new InputStream() {
                @Override public int read() throws IOException { throw new IOException(); }
                @Override public int read(byte[] b) { return b.length; }
            }) {
                assert "too-large".equals(PhotoSource.copy(tooLarge, slot));
                assert Files.size(result) <= PhotoSource.MAX;
            }
            Files.createFile(slot.resolve("capture.jpg"));
            PhotoSource.discardInterrupted(root);
            assert Files.notExists(slot);
            assert Files.isDirectory(unrelated);
        } finally {
            Files.deleteIfExists(result);
            Files.deleteIfExists(slot.resolve("capture.jpg"));
            Files.deleteIfExists(slot);
            Files.deleteIfExists(unrelated);
            Files.deleteIfExists(root);
        }
    }
}
