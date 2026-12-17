package org.grinsight.fly;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;

/** The selected image is copied to one pre-created, app-private directory.
 * The Rust side removes it after making the metadata-free preview. */
final class PhotoSource {
    static final long MAX = 16L * 1024 * 1024;

    static boolean validDirectory(String name) {
        return name.matches("adimg-[0-9A-Za-z]{16}");
    }

    static String copy(InputStream source, Path folder) throws IOException {
        if (source == null || !Files.isDirectory(folder, LinkOption.NOFOLLOW_LINKS)) return "failed";
        long remaining = MAX;
        try (OutputStream target = Files.newOutputStream(folder.resolve("image"), StandardOpenOption.CREATE_NEW)) {
            byte[] chunk = new byte[32768];
            int count;
            while ((count = source.read(chunk)) != -1) {
                if (count <= 0) return "failed";
                if (count > remaining) return "too-large";
                target.write(chunk, 0, count);
                remaining -= count;
            }
        }
        return remaining == MAX ? "failed" : "photo";
    }

    // A killed Activity cannot run TempDir's destructor. Only reclaim our
    // own private, generated selection slots on the next process start.
    static void discardInterrupted(Path root) {
        try (DirectoryStream<Path> items = Files.newDirectoryStream(root, "adimg-*")) {
            for (Path item : items) {
                if (!validDirectory(item.getFileName().toString())
                        || !Files.isDirectory(item, LinkOption.NOFOLLOW_LINKS)) continue;
                try {
                    Files.deleteIfExists(item.resolve("image"));
                    Files.deleteIfExists(item.resolve("capture.jpg"));
                    Files.deleteIfExists(item);
                } catch (IOException ignored) { }
            }
        } catch (IOException | SecurityException ignored) { }
    }
}
